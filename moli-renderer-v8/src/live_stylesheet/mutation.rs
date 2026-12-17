use super::{rule_operations::*, *};
use style::stylesheets::{FunctionDeclarations, FunctionRule};

pub(crate) enum FunctionDescriptorMutation<'text> {
    Replace(&'text str),
    Set { name: &'text str, value: &'text str },
}

impl FunctionDescriptorMutation<'_> {
    pub(crate) fn apply(
        self,
        context: &mut ParserContext<'_>,
        declarations: &mut FunctionDeclarations,
    ) -> bool {
        match self {
            Self::Replace(text) => {
                let mut input = Parser::new(text);
                *declarations = FunctionDeclarations::parse_descriptors(
                    context,
                    &declarations.return_type,
                    &mut input,
                );
                true
            }
            Self::Set { name, value: "" } => declarations.remove_descriptor(name).is_some(),
            Self::Set { name, value } => {
                let mut input = Parser::new(value);
                declarations
                    .set_descriptor(context, name, &mut input)
                    .is_ok()
            }
        }
    }
}

impl LiveStylesheet {
    pub(crate) fn insert_rule(
        &self,
        rule_text: &str,
        index: usize,
    ) -> Result<(), CssRuleInsertError> {
        self.insert_native_rule(rule_text, index).map(drop)
    }

    fn insert_native_rule(
        &self,
        rule_text: &str,
        index: usize,
    ) -> Result<CssRule, CssRuleInsertError> {
        let previous_rule_count = self.top_level_rule_count();
        let rule = self.parse_top_level_rule_for_insert(rule_text, index)?;
        let inserts_namespace = matches!(rule, CssRule::Namespace(_));
        self.ensure_owned_contents_for_mutation();
        if index < previous_rule_count {
            self.shift_rule_wrapper_paths_for_top_level_insert(index);
        }
        let contents = self.current_contents();
        {
            let mut guard = self.stylesheet.shared_lock.write();
            contents
                .rules
                .write_with(&mut guard)
                .0
                .insert(index, rule.clone());
        }
        if inserts_namespace {
            refresh_native_stylesheet_namespaces_after_cssom_mutation(&self.stylesheet);
        }
        self.reconcile_import_edges();
        #[cfg(test)]
        note_native_top_level_mutation_for_test();
        if let Some(mutation) =
            self.rule_mutation_for_rule(rule.clone(), &[], RuleChangeKind::Insertion)
        {
            self.note_exact_rule_mutations(vec![mutation]);
        } else {
            self.note_contents_mutation();
        }
        Ok(rule)
    }

    pub(crate) fn delete_rule(&self, index: usize) -> Result<(), CssRuleInsertError> {
        let removes_namespace = self.top_level_rule_is_namespace(index)?;
        let removed = self.rule_mutation_at_path(&[index], RuleChangeKind::Removal);
        self.ensure_owned_contents_for_mutation();
        let contents = self.current_contents();
        {
            let mut guard = self.stylesheet.shared_lock.write();
            contents.rules.write_with(&mut guard).remove_rule(index)?;
        }
        if removes_namespace {
            refresh_native_stylesheet_namespaces_after_cssom_mutation(&self.stylesheet);
        }
        self.reconcile_import_edges();
        self.shift_rule_wrapper_paths_for_top_level_delete(index);
        #[cfg(test)]
        note_native_top_level_mutation_for_test();
        if let Some(removed) = removed {
            self.note_exact_rule_mutations(vec![removed]);
        } else {
            self.note_contents_mutation();
        }
        Ok(())
    }

    pub(crate) fn replace_rule(
        &self,
        rule_text: &str,
        index: usize,
    ) -> Result<(), CssRuleInsertError> {
        let replaces_namespace = self.top_level_rule_is_namespace(index)?;
        let rule = self.parse_top_level_rule_for_insert(rule_text, index)?;
        let removed = self.rule_mutation_at_path(&[index], RuleChangeKind::Removal);
        let inserted = self.rule_mutation_for_rule(rule.clone(), &[], RuleChangeKind::Insertion);
        let inserts_namespace = matches!(rule, CssRule::Namespace(_));
        self.ensure_owned_contents_for_mutation();
        let contents = self.current_contents();
        {
            let mut guard = self.stylesheet.shared_lock.write();
            let rules = contents.rules.write_with(&mut guard);
            let Some(existing) = rules.0.get_mut(index) else {
                return Err(CssRuleInsertError::IndexSize);
            };
            *existing = rule;
        }
        if replaces_namespace || inserts_namespace {
            refresh_native_stylesheet_namespaces_after_cssom_mutation(&self.stylesheet);
        }
        self.reconcile_import_edges();
        self.replace_rule_wrapper_bindings_at_path(&[index]);
        #[cfg(test)]
        note_native_top_level_mutation_for_test();
        match (removed, inserted) {
            (Some(removed), Some(inserted)) => {
                self.note_exact_rule_mutations(vec![removed, inserted]);
            }
            _ => self.note_contents_mutation(),
        }
        Ok(())
    }

    pub(crate) fn insert_nested_rule(
        &self,
        parent_path: &[usize],
        rule_text: &str,
        index: usize,
        containing_rule_type_bits: u32,
        parse_relative_rule_type: Option<CssRuleType>,
    ) -> Result<(), CssRuleInsertError> {
        self.insert_native_nested_rule(
            parent_path,
            rule_text,
            index,
            containing_rule_type_bits,
            parse_relative_rule_type,
        )
        .map(drop)
    }

    fn insert_native_nested_rule(
        &self,
        parent_path: &[usize],
        rule_text: &str,
        index: usize,
        containing_rule_type_bits: u32,
        parse_relative_rule_type: Option<CssRuleType>,
    ) -> Result<CssRule, CssRuleInsertError> {
        let previous_rule_count = self
            .child_rule_count_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        let rule = self.parse_nested_rule_for_insert(
            parent_path,
            rule_text,
            index,
            containing_rule_type_bits,
            parse_relative_rule_type,
            false,
        )?;
        self.ensure_owned_contents_for_mutation();
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        parent.insert_child(
            &self.stylesheet.shared_lock,
            index,
            NativeStylesheetRule::Css(rule.clone()),
        )?;
        if index < previous_rule_count {
            self.shift_rule_wrapper_paths_for_insert(parent_path, index);
        }
        #[cfg(test)]
        note_native_nested_mutation_for_test();
        if let Some(mutation) =
            self.rule_mutation_for_rule(rule.clone(), parent_path, RuleChangeKind::Insertion)
        {
            self.note_exact_rule_mutations(vec![mutation]);
        } else {
            self.note_contents_mutation();
        }
        Ok(rule)
    }

    pub(crate) fn delete_nested_rule(
        &self,
        parent_path: &[usize],
        index: usize,
    ) -> Result<(), CssRuleInsertError> {
        let rule_count = self
            .native_rule_at_path(parent_path)
            .and_then(|rule| rule.nested_rule_count(&self.stylesheet.shared_lock.read()))
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        if index >= rule_count {
            return Err(CssRuleInsertError::IndexSize);
        }
        let mut removed_path = parent_path.to_vec();
        removed_path.push(index);
        let removed = self.rule_mutation_at_path(&removed_path, RuleChangeKind::Removal);
        self.ensure_owned_contents_for_mutation();
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        parent.remove_child(&self.stylesheet.shared_lock, index)?;
        self.shift_rule_wrapper_paths_for_delete(parent_path, index);
        #[cfg(test)]
        note_native_nested_mutation_for_test();
        if let Some(removed) = removed {
            self.note_exact_rule_mutations(vec![removed]);
        } else {
            self.note_contents_mutation();
        }
        Ok(())
    }

    pub(crate) fn replace_nested_rule(
        &self,
        parent_path: &[usize],
        rule_text: &str,
        index: usize,
        containing_rule_type_bits: u32,
        parse_relative_rule_type: Option<CssRuleType>,
    ) -> Result<(), CssRuleInsertError> {
        let rule = self.parse_nested_rule_for_insert(
            parent_path,
            rule_text,
            index,
            containing_rule_type_bits,
            parse_relative_rule_type,
            true,
        )?;
        let mut replaced_path = parent_path.to_vec();
        replaced_path.push(index);
        let removed = self.rule_mutation_at_path(&replaced_path, RuleChangeKind::Removal);
        let inserted =
            self.rule_mutation_for_rule(rule.clone(), parent_path, RuleChangeKind::Insertion);
        self.ensure_owned_contents_for_mutation();
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        parent.replace_child(
            &self.stylesheet.shared_lock,
            index,
            NativeStylesheetRule::Css(rule),
        )?;
        self.replace_rule_wrapper_bindings_at_path(&replaced_path);
        #[cfg(test)]
        note_native_nested_mutation_for_test();
        match (removed, inserted) {
            (Some(removed), Some(inserted)) => {
                self.note_exact_rule_mutations(vec![removed, inserted]);
            }
            _ => self.note_contents_mutation(),
        }
        Ok(())
    }

    pub(crate) fn insert_keyframe_rule(
        &self,
        parent_path: &[usize],
        rule_text: &str,
        index: usize,
    ) -> Result<(), CssRuleInsertError> {
        self.insert_native_keyframe_rule(parent_path, rule_text, index)
            .map(drop)
    }

    fn insert_native_keyframe_rule(
        &self,
        parent_path: &[usize],
        rule_text: &str,
        index: usize,
    ) -> Result<ServoArc<Locked<Keyframe>>, CssRuleInsertError> {
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        if parent.rule_type() != CssRuleType::Keyframes {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        let count = parent
            .child_rule_count(&self.stylesheet.shared_lock)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        if index > count {
            return Err(CssRuleInsertError::IndexSize);
        }
        let contents = self.current_contents();
        let rule = Keyframe::parse(rule_text, &contents, &self.stylesheet.shared_lock)
            .map_err(|_| CssRuleInsertError::Syntax)?;
        self.ensure_owned_contents_for_mutation();
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        parent.insert_child(
            &self.stylesheet.shared_lock,
            index,
            NativeStylesheetRule::Keyframe(rule.clone()),
        )?;
        if index < count {
            self.shift_rule_wrapper_paths_for_insert(parent_path, index);
        }
        #[cfg(test)]
        note_native_keyframe_mutation_for_test();
        if let Some(mutation) = self.rule_mutation_at_path(parent_path, RuleChangeKind::Generic) {
            self.note_exact_rule_mutations(vec![mutation]);
        } else {
            self.note_contents_mutation();
        }
        Ok(rule)
    }

    pub(crate) fn delete_keyframe_rule(
        &self,
        parent_path: &[usize],
        index: usize,
    ) -> Result<(), CssRuleInsertError> {
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        if parent.rule_type() != CssRuleType::Keyframes {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        let count = parent
            .child_rule_count(&self.stylesheet.shared_lock)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        if index >= count {
            return Err(CssRuleInsertError::IndexSize);
        }
        self.ensure_owned_contents_for_mutation();
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        parent.remove_child(&self.stylesheet.shared_lock, index)?;
        self.shift_rule_wrapper_paths_for_delete(parent_path, index);
        #[cfg(test)]
        note_native_keyframe_mutation_for_test();
        if let Some(mutation) = self.rule_mutation_at_path(parent_path, RuleChangeKind::Generic) {
            self.note_exact_rule_mutations(vec![mutation]);
        } else {
            self.note_contents_mutation();
        }
        Ok(())
    }

    pub(crate) fn replace_keyframe_rule(
        &self,
        parent_path: &[usize],
        rule_text: &str,
        index: usize,
    ) -> Result<(), CssRuleInsertError> {
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        if parent.rule_type() != CssRuleType::Keyframes {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        let count = parent
            .child_rule_count(&self.stylesheet.shared_lock)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        if index >= count {
            return Err(CssRuleInsertError::IndexSize);
        }
        let contents = self.current_contents();
        let rule = Keyframe::parse(rule_text, &contents, &self.stylesheet.shared_lock)
            .map_err(|_| CssRuleInsertError::Syntax)?;
        self.ensure_owned_contents_for_mutation();
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        parent.replace_child(
            &self.stylesheet.shared_lock,
            index,
            NativeStylesheetRule::Keyframe(rule),
        )?;
        let mut replaced_path = parent_path.to_vec();
        replaced_path.push(index);
        self.replace_rule_wrapper_bindings_at_path(&replaced_path);
        #[cfg(test)]
        note_native_keyframe_mutation_for_test();
        if let Some(mutation) = self.rule_mutation_at_path(parent_path, RuleChangeKind::Generic) {
            self.note_exact_rule_mutations(vec![mutation]);
        } else {
            self.note_contents_mutation();
        }
        Ok(())
    }

    pub(crate) fn set_media_rule_media(
        &self,
        rule_path: &[usize],
        media_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        if !matches!(
            self.native_rule_at_path(rule_path),
            Some(NativeStylesheetRule::Css(CssRule::Media(_)))
        ) {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        let media = crate::style_engine::media_list::parse_media_query_list_with_context(
            media_text,
            self.base_url(),
            self.quirks_mode,
        );
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(rule_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?
            .replace_media(&self.stylesheet.shared_lock, media)?;
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        Ok(())
    }

    pub(crate) fn set_custom_media_rule_query(
        &self,
        rule_path: &[usize],
        media_text: &str,
    ) -> bool {
        let valid_rule = self.native_rule_at_path(rule_path).is_some_and(|rule| {
            rule.rule_type() == CssRuleType::CustomMedia
                && rule.media_list(&self.stylesheet.shared_lock).is_some()
        });
        if !valid_rule {
            return false;
        }
        let media = crate::style_engine::media_list::parse_media_query_list_with_context(
            media_text,
            self.base_url(),
            self.quirks_mode,
        );
        self.ensure_owned_contents_for_mutation();
        if !self.native_rule_at_path(rule_path).is_some_and(|rule| {
            rule.replace_media(&self.stylesheet.shared_lock, media)
                .is_ok()
        }) {
            return false;
        }
        // A definition can affect any @media rule which refers to it.
        self.note_contents_mutation();
        true
    }

    pub(crate) fn set_import_rule_media(
        &self,
        rule_path: &[usize],
        media_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        if !matches!(
            self.native_rule_at_path(rule_path),
            Some(NativeStylesheetRule::Css(CssRule::Import(_)))
        ) {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        let media = crate::style_engine::media_list::parse_media_query_list_with_context(
            media_text,
            self.base_url(),
            self.quirks_mode,
        );
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(rule_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?
            .replace_media(&self.stylesheet.shared_lock, media)?;
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        Ok(())
    }

    pub(crate) fn set_font_feature_values_rule_font_family(
        &self,
        rule_path: &[usize],
        family_names: Vec<FamilyName>,
    ) -> Result<(), CssRuleInsertError> {
        self.mutate_font_feature_values_rule(rule_path, |rule| {
            rule.family_names = family_names;
        })
    }

    pub(crate) fn set_counter_style_property(
        &self,
        rule_path: &[usize],
        property: CssCounterStyleProperty,
        value: &str,
    ) -> bool {
        let Some(mut updated) = self
            .native_rule_at_path(rule_path)
            .and_then(|rule| rule.counter_style(&self.stylesheet.shared_lock))
        else {
            return false;
        };
        let changed = self.with_parser_context(CssRuleType::CounterStyle, None, |context| {
            property.set(&mut updated, context, value)
        });
        if !changed {
            return false;
        }
        // Validate before copying, then update the rule that belongs to this
        // sheet so a shared parsed stylesheet and its other owners stay intact.
        self.ensure_owned_contents_for_mutation();
        if !self.native_rule_at_path(rule_path).is_some_and(|rule| {
            rule.replace_counter_style(&self.stylesheet.shared_lock, updated)
                .is_ok()
        }) {
            return false;
        }
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        true
    }

    pub(crate) fn set_font_feature_values_rule_map_entry(
        &self,
        rule_path: &[usize],
        group: FontFeatureValuesMapGroup,
        name: &str,
        values: &[u32],
    ) -> Result<(), CssRuleInsertError> {
        let edit = FontFeatureValuesEntryEdit::parse(group, name, values)?;
        self.mutate_font_feature_values_rule(rule_path, |rule| edit.apply(rule))
    }

    pub(crate) fn delete_font_feature_values_rule_map_entry(
        &self,
        rule_path: &[usize],
        group: FontFeatureValuesMapGroup,
        name: &str,
    ) -> Result<bool, CssRuleInsertError> {
        let name = style::Atom::from(name);
        let exists = self.font_feature_values_rule_at_path(rule_path, |rule| {
            font_feature_values_rule_has_entry(rule, group, &name)
        })?;
        if !exists {
            return Ok(false);
        }
        self.mutate_font_feature_values_rule(rule_path, |rule| group.delete_entry(rule, &name))?;
        Ok(true)
    }

    pub(crate) fn clear_font_feature_values_rule_map(
        &self,
        rule_path: &[usize],
        group: FontFeatureValuesMapGroup,
    ) -> Result<bool, CssRuleInsertError> {
        if self.font_feature_values_rule_at_path(rule_path, |rule| group.is_empty(rule))? {
            return Ok(false);
        }
        self.mutate_font_feature_values_rule(rule_path, |rule| group.clear_entries(rule))?;
        Ok(true)
    }

    pub(super) fn font_feature_values_rule_at_path<R>(
        &self,
        rule_path: &[usize],
        read: impl FnOnce(&FontFeatureValuesRule) -> R,
    ) -> Result<R, CssRuleInsertError> {
        top_level_rule_index(rule_path)?;
        let Some(NativeStylesheetRule::Css(CssRule::FontFeatureValues(rule))) =
            self.native_rule_at_path(rule_path)
        else {
            return Err(CssRuleInsertError::HierarchyRequest);
        };
        Ok(read(rule.as_ref()))
    }

    fn mutate_font_feature_values_rule<R>(
        &self,
        rule_path: &[usize],
        mutate: impl FnOnce(&mut FontFeatureValuesRule) -> R,
    ) -> Result<R, CssRuleInsertError> {
        let index = top_level_rule_index(rule_path)?;
        if !matches!(
            self.native_rule_at_path(rule_path),
            Some(NativeStylesheetRule::Css(CssRule::FontFeatureValues(_)))
        ) {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        self.ensure_owned_contents_for_mutation();
        let contents = self.current_contents();
        let result = {
            let mut guard = self.stylesheet.shared_lock.write();
            let rules = contents.rules.write_with(&mut guard);
            let Some(CssRule::FontFeatureValues(rule)) = rules.0.get_mut(index) else {
                return Err(CssRuleInsertError::HierarchyRequest);
            };
            mutate(ServoArc::make_mut(rule))
        };
        // FontFeatureValuesRule is held directly in a ServoArc rather than a
        // Locked node. make_mut() can replace that Arc when a V8 lease retains
        // the prior value, so refresh only the wrapper bound to this root.
        self.refresh_rule_wrapper_bindings_at_path(rule_path);
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        Ok(result)
    }

    #[cfg(test)]
    pub(crate) fn set_style_rule_declarations(
        &self,
        rule_path: &[usize],
        declaration_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        let block = self.parse_declaration_block(declaration_text, CssRuleType::Style);
        self.set_declarations(rule_path, CssRuleType::Style, block)
    }

    #[cfg(test)]
    pub(crate) fn set_nested_declarations_rule_declarations(
        &self,
        rule_path: &[usize],
        declaration_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        let block = self.parse_declaration_block(declaration_text, CssRuleType::Style);
        self.set_declarations(rule_path, CssRuleType::NestedDeclarations, block)
    }

    #[cfg(test)]
    pub(crate) fn set_keyframe_rule_declarations(
        &self,
        parent_path: &[usize],
        index: usize,
        declaration_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        let block = self.parse_declaration_block(declaration_text, CssRuleType::Keyframe);
        self.set_declarations(
            &child_rule_path(parent_path, index),
            CssRuleType::Keyframe,
            block,
        )
    }

    pub(crate) fn set_declarations(
        &self,
        path: &[usize],
        rule_type: CssRuleType,
        declarations: PropertyDeclarationBlock,
    ) -> Result<(), CssRuleInsertError> {
        let error = if rule_type == CssRuleType::Keyframe {
            CssRuleInsertError::IndexSize
        } else {
            CssRuleInsertError::HierarchyRequest
        };
        if !matches!(
            rule_type,
            CssRuleType::Style | CssRuleType::NestedDeclarations | CssRuleType::Keyframe
        ) || !self
            .native_rule_at_path(path)
            .is_some_and(|rule| rule.rule_type() == rule_type)
        {
            return Err(error);
        }
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(path)
            .ok_or(error)?
            .replace_declarations(&self.stylesheet.shared_lock, declarations)
            .map_err(|_| error)?;
        let (notification_path, change_kind) = match rule_type {
            CssRuleType::Style => (path, RuleChangeKind::StyleRuleDeclarations),
            CssRuleType::Keyframe => (&path[..path.len() - 1], RuleChangeKind::Generic),
            _ => (path, RuleChangeKind::Generic),
        };
        self.note_rule_value_mutation_at_path(notification_path, change_kind);
        Ok(())
    }

    pub(crate) fn set_font_face_rule_descriptors(
        &self,
        rule_path: &[usize],
        descriptor_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        if !matches!(
            self.native_rule_at_path(rule_path),
            Some(NativeStylesheetRule::Css(CssRule::FontFace(_)))
        ) {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        let parsed = self.parse_font_face_descriptor_block(descriptor_text)?;
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(rule_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?
            .replace_font_face_descriptors(&self.stylesheet.shared_lock, parsed)?;
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        Ok(())
    }

    pub(crate) fn mutate_function_declarations(
        &self,
        rule_path: &[usize],
        mutation: FunctionDescriptorMutation<'_>,
    ) -> bool {
        let Some(NativeStylesheetRule::Css(CssRule::FunctionDeclarations(block))) =
            self.native_rule_at_path(rule_path)
        else {
            return false;
        };
        let mut declarations = block.read_with(&self.stylesheet.shared_lock.read()).clone();
        if !self.with_parser_context(CssRuleType::Function, None, |context| {
            mutation.apply(context, &mut declarations)
        }) {
            return false;
        }
        self.ensure_owned_contents_for_mutation();
        let Some(NativeStylesheetRule::Css(CssRule::FunctionDeclarations(block))) =
            self.native_rule_at_path(rule_path)
        else {
            return false;
        };
        *block.write_with(&mut self.stylesheet.shared_lock.write()) = declarations;
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        true
    }

    pub(crate) fn set_page_rule_descriptors(
        &self,
        rule_path: &[usize],
        descriptor_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        if !matches!(
            self.native_rule_at_path(rule_path),
            Some(NativeStylesheetRule::Css(CssRule::Page(_)))
        ) {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        let declarations = self.parse_declaration_block(descriptor_text, CssRuleType::Page);
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(rule_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?
            .replace_declarations(&self.stylesheet.shared_lock, declarations)?;
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        Ok(())
    }

    pub(crate) fn set_page_rule_selectors(
        &self,
        rule_path: &[usize],
        selector_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        if !matches!(
            self.native_rule_at_path(rule_path),
            Some(NativeStylesheetRule::Css(CssRule::Page(_)))
        ) {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        let selectors = self.with_parser_context(CssRuleType::Page, None, |context| {
            parse_page_selectors_with_stylo_context(selector_text, context)
        })?;
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(rule_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?
            .replace_page_selectors(&self.stylesheet.shared_lock, selectors)?;
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        Ok(())
    }

    pub(crate) fn set_page_margin_rule_descriptors(
        &self,
        rule_path: &[usize],
        descriptor_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        let rule_name = match self.native_rule_at_path(rule_path) {
            Some(NativeStylesheetRule::Css(CssRule::Margin(rule))) => {
                format!("@{}", rule.name())
            }
            _ => return Err(CssRuleInsertError::HierarchyRequest),
        };
        let declarations = self.parse_page_margin_descriptor_block(&rule_name, descriptor_text)?;
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(rule_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?
            .replace_declarations(&self.stylesheet.shared_lock, declarations)?;
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        Ok(())
    }

    pub(crate) fn set_style_rule_selector(
        &self,
        rule_path: &[usize],
        selector_text: &str,
        containing_rule_type_bits: u32,
        parse_relative_rule_type: Option<CssRuleType>,
    ) -> Result<(), CssRuleInsertError> {
        if !matches!(
            self.native_rule_at_path(rule_path),
            Some(NativeStylesheetRule::Css(CssRule::Style(_)))
        ) {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        let selectors = self.parse_style_rule_selectors(
            selector_text,
            containing_rule_type_bits,
            parse_relative_rule_type,
        )?;
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(rule_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?
            .replace_style_selectors(&self.stylesheet.shared_lock, selectors)?;
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        Ok(())
    }

    pub(crate) fn set_keyframe_rule_selector(
        &self,
        parent_path: &[usize],
        index: usize,
        selector_text: &str,
    ) -> Result<(), CssRuleInsertError> {
        let rule_path = child_rule_path(parent_path, index);
        if !matches!(
            self.native_rule_at_path(&rule_path),
            Some(NativeStylesheetRule::Keyframe(_))
        ) {
            return Err(CssRuleInsertError::IndexSize);
        }
        let selector = parse_keyframe_selectors(selector_text)?;
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(&rule_path)
            .ok_or(CssRuleInsertError::IndexSize)?
            .replace_keyframe_selectors(&self.stylesheet.shared_lock, selector)?;
        self.note_rule_value_mutation_at_path(parent_path, RuleChangeKind::Generic);
        Ok(())
    }

    pub(crate) fn set_keyframes_rule_name(
        &self,
        rule_path: &[usize],
        name: &str,
    ) -> Result<(), CssRuleInsertError> {
        if !matches!(
            self.native_rule_at_path(rule_path),
            Some(NativeStylesheetRule::Css(CssRule::Keyframes(_)))
        ) {
            return Err(CssRuleInsertError::HierarchyRequest);
        }
        self.ensure_owned_contents_for_mutation();
        self.native_rule_at_path(rule_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?
            .replace_keyframes_name(&self.stylesheet.shared_lock, name)?;
        self.note_rule_value_mutation_at_path(rule_path, RuleChangeKind::Generic);
        Ok(())
    }

    fn note_rule_value_mutation_at_path(&self, rule_path: &[usize], change_kind: RuleChangeKind) {
        #[cfg(test)]
        note_native_rule_value_mutation_for_test();
        if let Some(mutation) = self.rule_mutation_at_path(rule_path, change_kind) {
            self.note_exact_rule_mutations(vec![mutation]);
        } else {
            self.note_contents_mutation();
        }
    }

    fn note_exact_rule_mutations(&self, mutations: Vec<LiveStylesheetRuleMutation>) {
        debug_assert!(!mutations.is_empty());
        self.note_contents_mutation();
        let generation = self.cascade_generation();
        let mut batches = self.cascade_mutations.lock();
        let batch = batches
            .back_mut()
            .expect("a cascade mutation must publish one journal batch");
        debug_assert_eq!(batch.generation, generation);
        batch.mutation = LiveStylesheetCascadeMutation::Rules(mutations);
    }

    fn rule_mutation_at_path(
        &self,
        rule_path: &[usize],
        change_kind: RuleChangeKind,
    ) -> Option<LiveStylesheetRuleMutation> {
        let NativeStylesheetRule::Css(rule) = self.native_rule_at_path(rule_path)? else {
            return None;
        };
        let ancestor_path_len = rule_path.len().saturating_sub(1);
        Some(Self::rule_mutation_for_cascade(
            rule,
            self.css_rule_ancestors_at_path(&rule_path[..ancestor_path_len])?,
            change_kind,
        ))
    }

    fn rule_mutation_for_rule(
        &self,
        rule: CssRule,
        parent_path: &[usize],
        change_kind: RuleChangeKind,
    ) -> Option<LiveStylesheetRuleMutation> {
        Some(Self::rule_mutation_for_cascade(
            rule,
            self.css_rule_ancestors_at_path(parent_path)?,
            change_kind,
        ))
    }

    fn rule_mutation_for_cascade(
        rule: CssRule,
        ancestors: Vec<CssRule>,
        change_kind: RuleChangeKind,
    ) -> LiveStylesheetRuleMutation {
        if matches!(&rule, CssRule::NestedDeclarations(_))
            && let Some(style_index) = ancestors
                .iter()
                .rposition(|ancestor| matches!(ancestor, CssRule::Style(_)))
        {
            // Nested declarations inherit their selector from the nearest
            // enclosing style rule. Stylo therefore does not collect ordinary
            // element invalidations from the declaration rule itself. Report
            // the effective declaration change on that selector-bearing rule.
            return LiveStylesheetRuleMutation::new(
                ancestors[style_index].clone(),
                ancestors[..style_index].to_vec(),
                RuleChangeKind::StyleRuleDeclarations,
            );
        }
        LiveStylesheetRuleMutation::new(rule, ancestors, change_kind)
    }

    fn css_rule_ancestors_at_path(&self, path: &[usize]) -> Option<Vec<CssRule>> {
        let mut ancestors = Vec::with_capacity(path.len());
        for depth in 1..=path.len() {
            let NativeStylesheetRule::Css(rule) = self.native_rule_at_path(&path[..depth])? else {
                return None;
            };
            ancestors.push(rule);
        }
        Some(ancestors)
    }

    fn parse_declaration_block(
        &self,
        declaration_text: &str,
        rule_type: CssRuleType,
    ) -> PropertyDeclarationBlock {
        self.with_parser_context(rule_type, None, |context| {
            parse_rule_declarations(context, declaration_text)
        })
    }

    fn parse_style_rule_selectors(
        &self,
        selector_text: &str,
        containing_rule_type_bits: u32,
        parse_relative_rule_type: Option<CssRuleType>,
    ) -> Result<SelectorList<SelectorImpl>, CssRuleInsertError> {
        self.with_parser_context(CssRuleType::Style, parse_relative_rule_type, |context| {
            context.nesting_context = NestingContext::new(
                CssRuleTypes::from_bits(containing_rule_type_bits),
                parse_relative_rule_type,
            );
            parse_rule_selectors(context, selector_text)
        })
    }

    fn parse_font_face_descriptor_block(
        &self,
        descriptor_text: &str,
    ) -> Result<FontFaceRule, CssRuleInsertError> {
        self.with_parser_context(CssRuleType::FontFace, None, |context| {
            parse_font_face_cssom_rule_with_stylo_context(context, descriptor_text)
        })
    }

    fn parse_page_margin_descriptor_block(
        &self,
        rule_name: &str,
        descriptor_text: &str,
    ) -> Result<PropertyDeclarationBlock, CssRuleInsertError> {
        parse_margin_declarations(
            &self.stylesheet.shared_lock,
            &self.current_contents(),
            rule_name,
            descriptor_text,
        )
    }

    pub(crate) fn with_parser_context<R>(
        &self,
        rule_type: CssRuleType,
        parse_relative_rule_type: Option<CssRuleType>,
        f: impl FnOnce(&mut ParserContext<'_>) -> R,
    ) -> R {
        with_rule_parser_context(
            &self.current_contents(),
            rule_type,
            parse_relative_rule_type,
            f,
        )
    }

    fn parse_nested_rule_for_insert(
        &self,
        parent_path: &[usize],
        rule_text: &str,
        index: usize,
        containing_rule_type_bits: u32,
        parse_relative_rule_type: Option<CssRuleType>,
        replacing: bool,
    ) -> Result<CssRule, CssRuleInsertError> {
        let parent = self
            .native_rule_at_path(parent_path)
            .ok_or(CssRuleInsertError::HierarchyRequest)?;
        let lock = &self.stylesheet.shared_lock;
        if let Some(function) = self
            .css_rule_ancestors_at_path(parent_path)
            .and_then(|rules| {
                rules.into_iter().rev().find_map(|rule| match rule {
                    CssRule::Function(rule) => Some(rule),
                    _ => None,
                })
            })
        {
            let count = parent
                .nested_rule_count(&lock.read())
                .ok_or(CssRuleInsertError::HierarchyRequest)?;
            if index > count || (replacing && index == count) {
                return Err(CssRuleInsertError::IndexSize);
            }
            return self.with_parser_context(CssRuleType::Function, None, |context| {
                FunctionRule::parse_conditional_rule(
                    context,
                    lock,
                    &function.signature.return_type,
                    &mut Parser::new(rule_text),
                )
                .map_err(|_| CssRuleInsertError::Syntax)
            });
        }
        if replacing
            && index
                >= parent
                    .nested_rule_count(&lock.read())
                    .ok_or(CssRuleInsertError::HierarchyRequest)?
        {
            return Err(CssRuleInsertError::IndexSize);
        }
        parent.parse_nested_rule(
            lock,
            &self.current_contents(),
            rule_text,
            index,
            CssRuleTypes::from_bits(containing_rule_type_bits),
            parse_relative_rule_type,
        )
    }

    pub(super) fn current_contents(&self) -> ServoArc<StylesheetContents> {
        let guard = self.stylesheet.shared_lock.read();
        self.stylesheet.contents.read_with(&guard).clone()
    }

    pub(crate) fn top_level_rule_count(&self) -> usize {
        let guard = self.stylesheet.shared_lock.read();
        let contents = self.stylesheet.contents.read_with(&guard);
        contents.rules.read_with(&guard).0.len()
    }

    fn parse_top_level_rule_for_insert(
        &self,
        rule_text: &str,
        index: usize,
    ) -> Result<CssRule, CssRuleInsertError> {
        let import_loader = StylesheetImportPlaceholderLoader;
        let loader = matches!(self.allow_import_rules, AllowImportRules::Yes)
            .then_some(&import_loader as &dyn StylesheetLoader);
        let guard = self.stylesheet.shared_lock.read();
        let contents = self.stylesheet.contents.read_with(&guard);
        let parsed = contents.rules.read_with(&guard).parse_rule_for_insert(
            &self.stylesheet.shared_lock,
            rule_text,
            contents,
            index,
            CssRuleTypes::default(),
            None,
            loader,
            self.allow_import_rules,
        );
        parsed.map_err(|error| match CssRuleInsertError::from(error) {
            CssRuleInsertError::HierarchyRequest
                if css_text_starts_with_at_keyword(rule_text, "namespace")
                    && contents.rules.read_with(&guard).0.iter().any(|rule| {
                        !matches!(
                            rule,
                            CssRule::Import(_)
                                | CssRule::Namespace(_)
                                | CssRule::SupportsCondition(_)
                        )
                    }) =>
            {
                CssRuleInsertError::InvalidState
            }
            error => error,
        })
    }

    fn top_level_rule_is_namespace(&self, index: usize) -> Result<bool, CssRuleInsertError> {
        let guard = self.stylesheet.shared_lock.read();
        let contents = self.stylesheet.contents.read_with(&guard);
        contents
            .rules
            .read_with(&guard)
            .0
            .get(index)
            .map(|rule| matches!(rule, CssRule::Namespace(_)))
            .ok_or(CssRuleInsertError::IndexSize)
    }

    pub(crate) fn replace_from_text(&self, css_text: &str) {
        self.shared_initial_contents.borrow_mut().take();
        let shared_lock = self.stylesheet.shared_lock.clone();
        let replacement = ServoArc::new(parse_live_stylesheet(
            css_text,
            self.base_url(),
            self.stylesheet.media.clone(),
            shared_lock.clone(),
            self.quirks_mode,
            self.allow_import_rules,
        ));
        let source_declaration_override =
            stylesheet_eof_open_var_declaration_override(&replacement, css_text);
        let replacement_contents = {
            let guard = replacement.shared_lock.read();
            replacement.contents.read_with(&guard).clone()
        };
        // A whole-sheet replacement creates a new rule tree. Retained CSSRule
        // wrappers continue to expose the old native rules until the V8 layer
        // snapshots and releases them; they must never be rebound by matching
        // cssText against the replacement tree.
        self.retire_all_rule_wrapper_bindings();
        {
            let mut guard = shared_lock.write();
            *self.stylesheet.contents.write_with(&mut guard) = replacement_contents;
        }
        self.reconcile_import_edges();
        self.derived_state
            .font_face_rule_identities
            .lock()
            .entries
            .clear();
        self.note_contents_mutation();
        *self.source_declaration_override.borrow_mut() = source_declaration_override;
    }

    pub(crate) fn note_contents_mutation(&self) {
        self.source_declaration_override.borrow_mut().take();
        self.contents_revision
            .set(self.contents_revision.get().saturating_add(1));
        self.note_cascade_mutation();
        self.derived_state.clear_serialized_css_text();
        self.font_face_cache.borrow_mut().take();
    }

    pub(super) fn note_cascade_mutation(&self) {
        self.note_import_descendant_mutation();
    }
}
