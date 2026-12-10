pub(crate) use self::apply_live_stylesheet_css_rule_replacement_mutation as apply_live_stylesheet_style_rule_replacement_mutation;
use super::*;
use crate::live_stylesheet::{NativeStylesheetRule, StylesheetRuleWrapperBinding, rule_operations};
use style::{
    parser::NestingContext,
    stylesheets::{CssRule, CssRuleTypes},
};

pub(crate) fn apply_stylo_top_level_insert_rule_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sheet: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
    rule_text: &str,
    index: u32,
) -> Result<(), CssRuleInsertError> {
    insert_css_style_sheet_live_rule(scope, sheet, rule_text, index as usize)?;
    insert_css_rule_list_unmaterialized_rule(scope, rules, index);
    sync_css_style_sheet_change(scope, sheet);
    Ok(())
}

pub(crate) fn throw_insert_rule_error(scope: &mut v8::PinScope<'_, '_>, error: CssRuleInsertError) {
    match error {
        CssRuleInsertError::Syntax => {
            webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS rule.");
        }
        CssRuleInsertError::IndexSize => {
            webidl::throw_index_size_error(scope);
        }
        CssRuleInsertError::HierarchyRequest => {
            webidl::throw_dom_exception(
                scope,
                "HierarchyRequestError",
                "CSS rule cannot be inserted at this position.",
            );
        }
        CssRuleInsertError::InvalidState => {
            webidl::throw_dom_exception(
                scope,
                "InvalidStateError",
                "@namespace rules cannot be inserted while style rules remain.",
            );
        }
    }
}

pub(crate) fn build_css_rule_object_from_native_binding<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    binding: &crate::live_stylesheet::StylesheetRuleWrapperBinding,
    parent_style_sheet: Option<v8::Local<'s, v8::Object>>,
    parent_rule: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let rule_type = binding.rule_type();
    let rule = match rule_type {
        CssRuleType::Style => CssStyleRuleDeclaration {
            parent_style_sheet,
            parent_rule,
        }
        .bind(scope)
        .ok()?,
        CssRuleType::Keyframe => CssKeyframeRuleDeclaration {
            parent_style_sheet,
            parent_rule,
        }
        .bind(scope)
        .ok()?,
        CssRuleType::NestedDeclarations => CssNestedDeclarationsRuleDeclaration {
            parent_style_sheet,
            parent_rule: parent_rule?,
        }
        .bind(scope)
        .ok()?,
        CssRuleType::FontFeatureValues => {
            build_css_font_feature_values_rule_object_from_stylo_view(
                scope,
                binding.font_feature_values_view()?,
                parent_style_sheet,
                parent_rule,
            )
        }
        CssRuleType::Property => CssPropertyRuleDeclaration {
            rule_type: CSS_RULE_UNKNOWN_RULE_TYPE,
            parent_style_sheet,
            parent_rule,
        }
        .bind(scope)
        .ok()?,
        CssRuleType::Margin => CssMarginRuleDeclaration {
            parent_style_sheet,
            parent_rule,
        }
        .bind(scope)
        .ok()?,
        rule_type => build_css_generic_at_rule_object_from_stylo_rule_type(
            scope,
            rule_type,
            parent_style_sheet,
            parent_rule,
        ),
    };
    note_css_rule_wrapper_construction();
    Some(rule)
}

pub(crate) fn apply_stylo_top_level_delete_rule_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sheet: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
    index: u32,
) -> Result<(), CssRuleInsertError> {
    delete_css_style_sheet_live_rule(scope, sheet, index as usize)?;
    delete_css_rule_list_rule(scope, rules, index);
    Ok(())
}

pub(crate) fn throw_delete_rule_error(scope: &mut v8::PinScope<'_, '_>, error: CssRuleInsertError) {
    match error {
        CssRuleInsertError::IndexSize => webidl::throw_index_size_error(scope),
        CssRuleInsertError::InvalidState => {
            webidl::throw_dom_exception(
                scope,
                "InvalidStateError",
                "@namespace rules cannot be removed while style rules remain.",
            );
        }
        CssRuleInsertError::HierarchyRequest => {
            webidl::throw_dom_exception(
                scope,
                "HierarchyRequestError",
                "CSS rule cannot be deleted from this stylesheet.",
            );
        }
        CssRuleInsertError::Syntax => {
            webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS rule.");
        }
    }
}

pub(crate) fn apply_live_stylesheet_nested_rule_insert_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: v8::Local<'s, v8::Object>,
    rule_text: &str,
    index: u32,
    parent_style_sheet: v8::Local<'s, v8::Object>,
    parent_path: &[usize],
    style_rule_context: StyleRuleSelectorContext,
    containing_rule_type_bits: u32,
) -> Result<(), CssRuleInsertError> {
    insert_css_style_sheet_live_nested_rule(
        scope,
        parent_style_sheet,
        parent_path,
        rule_text,
        index as usize,
        containing_rule_type_bits,
        stylo_parse_relative_rule_type(style_rule_context),
    )?;
    insert_css_rule_list_unmaterialized_rule(scope, rules, index);
    sync_css_style_sheet_change(scope, parent_style_sheet);
    Ok(())
}

pub(crate) fn apply_live_stylesheet_nested_rule_delete_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: v8::Local<'s, v8::Object>,
    index: u32,
    parent_style_sheet: v8::Local<'s, v8::Object>,
    parent_path: &[usize],
) -> Result<(), CssRuleInsertError> {
    delete_css_style_sheet_live_nested_rule(
        scope,
        parent_style_sheet,
        parent_path,
        index as usize,
    )?;
    delete_css_rule_list_rule(scope, rules, index);
    sync_css_style_sheet_change(scope, parent_style_sheet);
    Ok(())
}

pub(crate) fn apply_live_stylesheet_keyframe_rule_insert_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: v8::Local<'s, v8::Object>,
    rule_text: &str,
    index: u32,
    parent_style_sheet: v8::Local<'s, v8::Object>,
    parent_path: &[usize],
) -> Result<(), CssRuleInsertError> {
    insert_css_style_sheet_live_keyframe_rule(
        scope,
        parent_style_sheet,
        parent_path,
        rule_text,
        index as usize,
    )?;
    insert_css_rule_list_unmaterialized_rule(scope, rules, index);
    sync_css_style_sheet_change(scope, parent_style_sheet);
    Ok(())
}

pub(crate) fn apply_live_stylesheet_keyframe_rule_delete_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: v8::Local<'s, v8::Object>,
    index: u32,
    parent_style_sheet: v8::Local<'s, v8::Object>,
    parent_path: &[usize],
) -> Result<(), CssRuleInsertError> {
    delete_css_style_sheet_live_keyframe_rule(
        scope,
        parent_style_sheet,
        parent_path,
        index as usize,
    )?;
    delete_css_rule_list_rule(scope, rules, index);
    sync_css_style_sheet_change(scope, parent_style_sheet);
    Ok(())
}

pub(crate) fn css_rule_native_font_face_rule_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<CssFontFaceRuleView> {
    with_css_rule_native_binding(
        scope,
        rule,
        crate::live_stylesheet::StylesheetRuleWrapperBinding::font_face_view,
    )?
}

pub(crate) fn css_rule_native_import_rule_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<CssImportRuleView> {
    with_css_rule_native_binding(
        scope,
        rule,
        crate::live_stylesheet::StylesheetRuleWrapperBinding::import_view,
    )?
}

pub(crate) fn css_rule_native_namespace_rule_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<CssNamespaceRuleView> {
    with_css_rule_native_binding(
        scope,
        rule,
        crate::live_stylesheet::StylesheetRuleWrapperBinding::namespace_view,
    )?
}

pub(crate) fn css_rule_native_margin_rule_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<CssMarginRuleView> {
    with_css_rule_native_binding(
        scope,
        rule,
        crate::live_stylesheet::StylesheetRuleWrapperBinding::margin_view,
    )?
}

pub(crate) fn css_rule_native_property_rule_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<CssPropertyRuleView> {
    with_css_rule_native_binding(
        scope,
        rule,
        crate::live_stylesheet::StylesheetRuleWrapperBinding::property_view,
    )?
}

pub(crate) fn css_rule_native_font_feature_values_rule_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<CssFontFeatureValuesRuleView> {
    with_css_rule_native_binding(
        scope,
        rule,
        crate::live_stylesheet::StylesheetRuleWrapperBinding::font_feature_values_view,
    )?
}

pub(crate) fn css_style_rule_selector_text_from_live_stylesheet_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    css_rule_native_style_selector_text(scope, object)
}

pub(crate) fn nested_rule_block_text_from_stylo_mutation(
    mutation: CssDetachedRuleListMutation,
) -> String {
    let mut parts = Vec::new();
    if let Some(declaration_text) = mutation.first_declaration_text {
        let declaration_text = declaration_text.trim();
        if !declaration_text.is_empty() {
            parts.push(declaration_text.to_owned());
        }
    }
    parts.extend(mutation.rules.into_iter().filter_map(|rule| {
        let css_text = rule.css_text.trim();
        (!css_text.is_empty()).then(|| css_text.to_owned())
    }));
    parts.join("\n")
}

pub(crate) fn apply_live_stylesheet_rule_declaration_block_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    rule_type: CssRuleType,
    declaration_text: &str,
) -> bool {
    let Some(sheet) = get_private_object(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT) else {
        return false;
    };
    let Some(path) = css_rule_attached_native_path(scope, rule, sheet) else {
        return false;
    };
    let Some(stylesheet) = css_style_sheet_live_stylesheet(scope, sheet) else {
        return false;
    };
    let block = stylesheet.with_parser_context(rule_type, None, |context| {
        rule_operations::parse_rule_declarations(context, declaration_text)
    });
    if stylesheet
        .set_declarations(&path, rule_type, block)
        .is_err()
    {
        return false;
    }
    sync_css_style_sheet_change(scope, sheet);
    true
}

pub(crate) fn css_style_rule_css_text_reset_can_use_live_stylesheet_declaration_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    parsed: &CssStyleRuleTextParts,
) -> bool {
    if css_rule_current_stylo_rule_type_from_object(scope, rule) != Some(CssRuleType::Style) {
        return false;
    }
    if css_style_rule_current_selector(scope, rule).as_deref() != Some(&parsed.selector_text) {
        return false;
    }
    if css_style_rule_current_has_nested_rules(scope, rule) {
        return false;
    }
    css_style_rule_style_text_has_nested_rules_with_stylo_context(scope, rule, &parsed.style_text)
        == Some(false)
}

pub(crate) fn css_keyframe_rule_css_text_reset_can_use_live_stylesheet_declaration_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    parsed: &CssStyleRuleTextParts,
) -> bool {
    if css_rule_current_stylo_rule_type_from_object(scope, rule) != Some(CssRuleType::Keyframe) {
        return false;
    }
    let Some(current_key_text) = css_rule_native_keyframe_selector_text(scope, rule) else {
        return false;
    };
    keyframe_selector_texts_match_with_stylo(&current_key_text, &parsed.selector_text)
}

pub(crate) fn apply_css_font_face_rule_descriptor_block_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    descriptor_text: &str,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        let descriptors = binding.detached_parser_context(
            CssRuleType::FontFace,
            &Default::default(),
            |context| {
                moli_css_parse::parse_font_face_cssom_rule_with_stylo_context(
                    context,
                    descriptor_text,
                )
            },
        );
        return descriptors
            .and_then(|descriptors| {
                binding
                    .native_rule()
                    .replace_font_face_descriptors(binding.shared_lock(), descriptors)
            })
            .is_ok();
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_font_face_rule_descriptors(
        scope,
        parent_style_sheet,
        &rule_path,
        descriptor_text,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_css_page_rule_descriptor_block_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    descriptor_text: &str,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        let declarations =
            binding.detached_parser_context(CssRuleType::Page, &Default::default(), |context| {
                rule_operations::parse_rule_declarations(context, descriptor_text)
            });
        return binding
            .native_rule()
            .replace_declarations(binding.shared_lock(), declarations)
            .is_ok();
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_page_rule_descriptors(
        scope,
        parent_style_sheet,
        &rule_path,
        descriptor_text,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_css_page_margin_rule_descriptor_block_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    descriptor_text: &str,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        let NativeStylesheetRule::Css(CssRule::Margin(margin)) = binding.native_rule() else {
            return false;
        };
        let contents = binding.detached_parse_contents(Default::default());
        let lock = binding.shared_lock();
        return rule_operations::parse_margin_declarations(
            lock,
            &contents,
            &format!("@{}", margin.name()),
            descriptor_text,
        )
        .and_then(|declarations| {
            binding
                .native_rule()
                .replace_declarations(lock, declarations)
        })
        .is_ok();
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_page_margin_rule_descriptors(
        scope,
        parent_style_sheet,
        &rule_path,
        descriptor_text,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_css_keyframe_rule_selector_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    selector_text: &str,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        return crate::live_stylesheet::parse_keyframe_selectors(selector_text)
            .and_then(|selectors| {
                binding
                    .native_rule()
                    .replace_keyframe_selectors(binding.shared_lock(), selectors)
            })
            .is_ok();
    }
    let Some(parent_rule) = get_private_value(scope, rule, CSS_RULE_PARENT_RULE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(parent_path) =
        css_rule_path_in_parent_style_sheet(scope, parent_rule, parent_style_sheet)
    else {
        return false;
    };
    let Some(rules) = get_private_value(scope, parent_rule, CSS_KEYFRAMES_RULE_RULES_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(index) = css_rule_list_rule_index(scope, rules, rule) else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_keyframe_rule_selector(
        scope,
        parent_style_sheet,
        &parent_path,
        index as usize,
        selector_text,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_css_style_rule_selector_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    selector_text: &str,
) -> bool {
    let parent_rule = get_private_value(scope, rule, CSS_RULE_PARENT_RULE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let (containing_rule_type_bits, parse_relative_rule_type) =
        if let Some(parent_rule) = parent_rule {
            let Some(containing_rule_type_bits) =
                stylo_containing_rule_type_bits_for_parent_rule(scope, parent_rule)
            else {
                return false;
            };
            let style_rule_context =
                css_style_rule_selector_context_for_parent_rule(scope, Some(parent_rule));
            (
                containing_rule_type_bits,
                stylo_parse_relative_rule_type(style_rule_context),
            )
        } else {
            (0, None)
        };
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        let namespaces =
            detached_rule_namespaces(&css_style_rule_selector_namespace_context(scope, rule));
        let selectors =
            binding.detached_parser_context(CssRuleType::Style, &namespaces, |context| {
                context.nesting_context = NestingContext::new(
                    CssRuleTypes::from_bits(containing_rule_type_bits),
                    parse_relative_rule_type,
                );
                rule_operations::parse_rule_selectors(context, selector_text)
            });
        return selectors
            .and_then(|selectors| {
                binding
                    .native_rule()
                    .replace_style_selectors(binding.shared_lock(), selectors)
            })
            .is_ok();
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_style_rule_selector(
        scope,
        parent_style_sheet,
        &rule_path,
        selector_text,
        containing_rule_type_bits,
        parse_relative_rule_type,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

fn reset_css_rule_children_after_replacement<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    rule_type: CssRuleType,
) {
    let Some(slot) = css_rule_nested_rules_slot_for_stylo_rule_type(rule_type) else {
        return;
    };
    let Some(rules) = get_private_object(scope, rule, slot) else {
        return;
    };

    for (_, child) in css_rule_list_materialized_entries(scope, rules) {
        detach_css_rule_from_parent(scope, child);
    }

    reset_css_rule_list_materialized_items(scope, rules);
    initialize_native_css_rule_child_list(scope, rule, rules);
}

fn sync_attached_css_rule_after_replacement<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    parent_style_sheet: v8::Local<'s, v8::Object>,
) -> bool {
    if !sync_native_css_rule_wrapper_after_replacement(scope, rule) {
        return false;
    }
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(super) fn sync_native_css_rule_wrapper_after_replacement<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(rule_type) = css_rule_native_rule_type(scope, rule) else {
        return false;
    };
    match rule_type {
        CssRuleType::FontFace => {
            if let Some(view) = css_rule_native_font_face_rule_read(scope, rule) {
                sync_css_font_face_rule_style_wrapper_from_stylo_view(scope, rule, &view);
            }
        }
        CssRuleType::FontFeatureValues => {
            sync_css_font_feature_values_rule_slots_from_current_rule(scope, rule)
        }
        CssRuleType::Margin => {
            if let Some(style) = get_private_object(scope, rule, CSS_MARGIN_RULE_STYLE_OBJECT_SLOT)
            {
                sync_css_margin_rule_style_wrapper_from_current_rule(scope, rule, style);
            }
        }
        CssRuleType::Page => {
            if let Some(style) = get_private_object(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT) {
                sync_css_page_rule_style_wrapper_from_current_rule(scope, rule, style);
            }
        }
        CssRuleType::Media => {
            if let Some(view) = css_rule_native_condition_read(scope, rule) {
                sync_media_rule_media_list_slot(scope, rule, &view.condition_text);
            }
        }
        CssRuleType::Import => sync_import_rule_media_list_slot_from_current_rule(scope, rule),
        _ => {}
    }
    reset_css_rule_children_after_replacement(scope, rule, rule_type);
    true
}

pub(crate) fn apply_live_stylesheet_relative_style_rule_replacement_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    rule_text: &str,
) -> bool {
    if css_rule_current_stylo_rule_type_from_object(scope, rule) != Some(CssRuleType::Style) {
        return false;
    }
    let Some(parent_rule) = get_private_value(scope, rule, CSS_RULE_PARENT_RULE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let style_rule_context =
        css_style_rule_selector_context_for_parent_rule(scope, Some(parent_rule));
    if style_rule_context == StyleRuleSelectorContext::TopLevel {
        return false;
    }
    apply_live_stylesheet_style_rule_replacement_mutation(scope, rule, rule_text)
}

pub(crate) fn apply_live_stylesheet_css_rule_replacement_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    rule_text: &str,
) -> bool {
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    if rule_path.len() == 1 {
        let index = rule_path[0];
        let Ok(()) = replace_css_style_sheet_live_rule(scope, parent_style_sheet, rule_text, index)
        else {
            return false;
        };
        sync_attached_css_rule_after_replacement(scope, rule, parent_style_sheet);
        sync_css_style_sheet_change(scope, parent_style_sheet);
        return true;
    }

    let Some(parent_rule) = get_private_value(scope, rule, CSS_RULE_PARENT_RULE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(containing_rule_type_bits) =
        stylo_containing_rule_type_bits_for_parent_rule(scope, parent_rule)
    else {
        return false;
    };
    let parent_path = &rule_path[..rule_path.len() - 1];
    let index = *rule_path.last().unwrap_or(&0);
    let style_rule_context =
        css_style_rule_selector_context_for_parent_rule(scope, Some(parent_rule));
    let Ok(()) = replace_css_style_sheet_live_nested_rule(
        scope,
        parent_style_sheet,
        parent_path,
        rule_text,
        index,
        containing_rule_type_bits,
        stylo_parse_relative_rule_type(style_rule_context),
    ) else {
        return false;
    };
    sync_attached_css_rule_after_replacement(scope, rule, parent_style_sheet);
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_live_stylesheet_keyframe_rule_replacement_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    rule_text: &str,
) -> bool {
    let Some(parent_rule) = get_private_value(scope, rule, CSS_RULE_PARENT_RULE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(parent_path) =
        css_rule_path_in_parent_style_sheet(scope, parent_rule, parent_style_sheet)
    else {
        return false;
    };
    let Some(rules) = get_private_value(scope, parent_rule, CSS_KEYFRAMES_RULE_RULES_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(index) = css_rule_list_rule_index(scope, rules, rule) else {
        return false;
    };
    let Ok(()) = replace_css_style_sheet_live_keyframe_rule(
        scope,
        parent_style_sheet,
        &parent_path,
        rule_text,
        index as usize,
    ) else {
        return false;
    };
    let mut rule_path = parent_path;
    rule_path.push(index as usize);
    sync_attached_css_rule_after_replacement(scope, rule, parent_style_sheet);
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_css_keyframes_rule_name_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    name: &str,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        return binding
            .native_rule()
            .replace_keyframes_name(binding.shared_lock(), name)
            .is_ok();
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) =
        set_css_style_sheet_live_keyframes_rule_name(scope, parent_style_sheet, &rule_path, name)
    else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_css_page_rule_selector_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    selector_text: &str,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        let selectors =
            binding.detached_parser_context(CssRuleType::Page, &Default::default(), |context| {
                moli_css_parse::parse_page_selectors_with_stylo_context(selector_text, context)
            });
        return selectors
            .and_then(|selectors| {
                binding
                    .native_rule()
                    .replace_page_selectors(binding.shared_lock(), selectors)
            })
            .is_ok();
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_page_rule_selectors(
        scope,
        parent_style_sheet,
        &rule_path,
        selector_text,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn initialize_native_css_rule_child_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
) {
    let parent_style_sheet = get_private_object(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT);
    bind_css_rule_list_to_parent(scope, rules, parent_style_sheet, Some(rule));
}

pub(crate) fn apply_css_media_rule_media_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    media_text: &str,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        return binding.replace_media_text(media_text).is_ok();
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_media_rule_media(
        scope,
        parent_style_sheet,
        &rule_path,
        media_text,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_css_import_rule_media_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    media_text: &str,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        return binding.replace_media_text(media_text).is_ok();
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_import_rule_media(
        scope,
        parent_style_sheet,
        &rule_path,
        media_text,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

fn edit_isolated_font_feature_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    binding: StylesheetRuleWrapperBinding,
    edit: impl FnOnce(&mut style::stylesheets::font_feature_values_rule::FontFeatureValuesRule) -> bool,
) -> bool {
    let NativeStylesheetRule::Css(CssRule::FontFeatureValues(current)) = binding.native_rule()
    else {
        return false;
    };
    let mut next = current.as_ref().clone();
    if !edit(&mut next) {
        return true;
    }
    let replacement =
        NativeStylesheetRule::Css(CssRule::FontFeatureValues(style::servo_arc::Arc::new(next)));
    replace_detached_native_rule(scope, rule, binding, replacement).is_ok()
}

pub(crate) fn apply_css_font_feature_values_rule_font_family_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    font_families: Vec<style::values::computed::font::FamilyName>,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        return edit_isolated_font_feature_values(scope, rule, binding, |current| {
            current.family_names = font_families;
            true
        });
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_font_feature_values_rule_font_family(
        scope,
        parent_style_sheet,
        &rule_path,
        font_families,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_css_font_feature_values_rule_map_entry_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    group: crate::live_stylesheet::FontFeatureValuesMapGroup,
    name: &str,
    values: &[u32],
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        let Ok(edit) = rule_operations::FontFeatureValuesEntryEdit::parse(group, name, values)
        else {
            return false;
        };
        return edit_isolated_font_feature_values(scope, rule, binding, |current| {
            edit.apply(current);
            true
        });
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(()) = set_css_style_sheet_live_font_feature_values_rule_map_entry(
        scope,
        parent_style_sheet,
        &rule_path,
        group,
        name,
        values,
    ) else {
        return false;
    };
    sync_css_style_sheet_change(scope, parent_style_sheet);
    true
}

pub(crate) fn apply_live_stylesheet_font_feature_values_rule_map_entry_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    group: crate::live_stylesheet::FontFeatureValuesMapGroup,
    name: &str,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        let name = style::Atom::from(name);
        return edit_isolated_font_feature_values(scope, rule, binding, |current| {
            group.delete_entry(current, &name)
        });
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(changed) = delete_css_style_sheet_live_font_feature_values_rule_map_entry(
        scope,
        parent_style_sheet,
        &rule_path,
        group,
        name,
    ) else {
        return false;
    };
    if changed {
        sync_css_style_sheet_change(scope, parent_style_sheet);
    }
    true
}

pub(crate) fn apply_css_font_feature_values_rule_map_clear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    group: crate::live_stylesheet::FontFeatureValuesMapGroup,
) -> bool {
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        return edit_isolated_font_feature_values(scope, rule, binding, |current| {
            if group.is_empty(current) {
                return false;
            }
            group.clear_entries(current);
            true
        });
    }
    let Some(parent_style_sheet) = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return false;
    };
    let Some(rule_path) = css_rule_path_in_parent_style_sheet(scope, rule, parent_style_sheet)
    else {
        return false;
    };
    let Ok(changed) = clear_css_style_sheet_live_font_feature_values_rule_map(
        scope,
        parent_style_sheet,
        &rule_path,
        group,
    ) else {
        return false;
    };
    if changed {
        sync_css_style_sheet_change(scope, parent_style_sheet);
    }
    true
}

pub(crate) fn sync_css_font_face_rule_style_wrapper_from_stylo_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    rule_view: &CssFontFaceRuleView,
) {
    sync_css_font_face_rule_style_wrapper_from_text(scope, rule, &rule_view.style_text);
}

fn sync_css_font_face_rule_style_wrapper_from_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    style_text: &str,
) {
    let Some(style) = get_private_value(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    set_style_object_css_text_without_notify(scope, style, style_text);
}
