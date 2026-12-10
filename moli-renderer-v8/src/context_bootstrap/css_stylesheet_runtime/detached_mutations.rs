use super::*;
use crate::live_stylesheet::{NativeStylesheetRule, StylesheetRuleWrapperBinding};
use style::{
    Namespace, Prefix,
    stylesheets::keyframes_rule::Keyframe,
    stylesheets::{AllowImportRules, CssRuleTypes, CssRules, Namespaces},
};

#[cfg(test)]
thread_local! {
    static DETACHED_RULE_MUTATION_COUNT: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
}

#[cfg(test)]
pub(crate) fn reset_detached_rule_mutation_count_for_test() {
    DETACHED_RULE_MUTATION_COUNT.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn detached_rule_mutation_count_for_test() -> usize {
    DETACHED_RULE_MUTATION_COUNT.with(std::cell::Cell::get)
}

fn record_detached_rule_mutation() {
    #[cfg(test)]
    DETACHED_RULE_MUTATION_COUNT.with(|count| count.set(count.get().saturating_add(1)));
}

pub(super) fn detached_rule_namespaces(context: &CssomSelectorNamespaceContext) -> Namespaces {
    Namespaces {
        default: context
            .default_namespace_uri
            .as_deref()
            .map(Namespace::from),
        prefixes: context
            .namespace_prefixes
            .iter()
            .map(|(prefix, uri)| (Prefix::from(prefix.as_str()), Namespace::from(uri.as_str())))
            .collect(),
    }
}

pub(crate) fn apply_detached_nested_rule_insert_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
    rule_text: &str,
    index: u32,
    selector_context: &CssomSelectorNamespaceContext,
    style_rule_context: StyleRuleSelectorContext,
    containing_rule_type_bits: u32,
) -> Result<(), CssRuleInsertError> {
    record_detached_rule_mutation();
    let binding =
        css_rule_isolated_binding(scope, parent_rule).ok_or(CssRuleInsertError::InvalidState)?;
    let contents = binding.detached_parse_contents(detached_rule_namespaces(selector_context));
    let lock = binding.shared_lock();
    let parent = binding.native_rule();
    let rule = if let Some(function) = function_rules::containing_function_rule(scope, parent_rule)
    {
        function_rules::parse_detached_function_child(
            scope,
            function,
            &binding,
            &contents.namespaces,
            rule_text,
        )?
    } else {
        parent.parse_nested_rule(
            lock,
            &contents,
            rule_text,
            index as usize,
            CssRuleTypes::from_bits(containing_rule_type_bits),
            stylo_parse_relative_rule_type(style_rule_context),
        )?
    };
    parent.insert_child(lock, index as usize, NativeStylesheetRule::Css(rule))?;
    insert_css_rule_list_unmaterialized_rule(scope, rules, index);
    Ok(())
}

pub(crate) fn apply_detached_keyframe_rule_insert_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
    rule_text: &str,
    index: u32,
) -> Result<(), CssRuleInsertError> {
    record_detached_rule_mutation();
    let binding =
        css_rule_isolated_binding(scope, parent_rule).ok_or(CssRuleInsertError::InvalidState)?;
    let contents = binding.detached_parse_contents(Namespaces::default());
    let lock = binding.shared_lock();
    let rule =
        Keyframe::parse(rule_text, &contents, lock).map_err(|_| CssRuleInsertError::Syntax)?;
    binding.native_rule().insert_child(
        lock,
        index as usize,
        NativeStylesheetRule::Keyframe(rule),
    )?;
    insert_css_rule_list_unmaterialized_rule(scope, rules, index);
    Ok(())
}

pub(crate) fn apply_detached_rule_delete_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
    index: u32,
) -> Result<(), CssRuleInsertError> {
    record_detached_rule_mutation();
    let binding =
        css_rule_isolated_binding(scope, parent_rule).ok_or(CssRuleInsertError::InvalidState)?;
    binding
        .native_rule()
        .remove_child(binding.shared_lock(), index as usize)?;
    delete_css_rule_list_rule(scope, rules, index);
    Ok(())
}

pub(super) fn replace_detached_native_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    binding: StylesheetRuleWrapperBinding,
    replacement: NativeStylesheetRule,
) -> Result<(), CssRuleInsertError> {
    if let Some(parent_rule) = get_private_object(scope, rule, CSS_RULE_PARENT_RULE_SLOT) {
        let parent = css_rule_isolated_binding(scope, parent_rule)
            .ok_or(CssRuleInsertError::InvalidState)?;
        let index = parent
            .child_index(&binding)
            .ok_or(CssRuleInsertError::InvalidState)?;
        parent
            .native_rule()
            .replace_child(parent.shared_lock(), index, replacement.clone())?;
    }
    bind_native_css_rule_wrapper(scope, rule, binding.with_rule(replacement))
        .ok_or(CssRuleInsertError::InvalidState)?;
    Ok(())
}

pub(super) fn replace_isolated_css_rule_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    binding: StylesheetRuleWrapperBinding,
    text: &str,
) -> Result<(), CssRuleInsertError> {
    let selector_context = css_style_rule_selector_namespace_context(scope, rule);
    let contents = binding.detached_parse_contents(detached_rule_namespaces(&selector_context));
    let lock = binding.shared_lock();
    let replacement = if binding.rule_type() == CssRuleType::Keyframe {
        NativeStylesheetRule::Keyframe(
            Keyframe::parse(text, &contents, lock).map_err(|_| CssRuleInsertError::Syntax)?,
        )
    } else if let Some(parent_rule) = get_private_object(scope, rule, CSS_RULE_PARENT_RULE_SLOT) {
        let parent = css_rule_isolated_binding(scope, parent_rule)
            .ok_or(CssRuleInsertError::InvalidState)?;
        let index = parent
            .child_index(&binding)
            .ok_or(CssRuleInsertError::InvalidState)?;
        let containing_rule_types =
            stylo_containing_rule_type_bits_for_parent_rule(scope, parent_rule)
                .ok_or(CssRuleInsertError::HierarchyRequest)?;
        let selector_context =
            css_style_rule_selector_context_for_parent_rule(scope, Some(parent_rule));
        NativeStylesheetRule::Css(parent.native_rule().parse_nested_rule(
            lock,
            &contents,
            text,
            index,
            CssRuleTypes::from_bits(containing_rule_types),
            stylo_parse_relative_rule_type(selector_context),
        )?)
    } else {
        let loader = moli_css_parse::StylesheetImportPlaceholderLoader;
        let (loader, allow): (_, _) = if binding.rule_type() == CssRuleType::Import {
            (
                Some(&loader as &dyn style::stylesheets::StylesheetLoader),
                AllowImportRules::Yes,
            )
        } else {
            (None, AllowImportRules::No)
        };
        NativeStylesheetRule::Css(CssRules(Vec::new()).parse_rule_for_insert(
            lock,
            text,
            &contents,
            0,
            CssRuleTypes::default(),
            None,
            loader,
            allow,
        )?)
    };
    if replacement.rule_type() != binding.rule_type() {
        return Err(CssRuleInsertError::HierarchyRequest);
    }
    replace_detached_native_rule(scope, rule, binding, replacement)?;
    sync_native_css_rule_wrapper_after_replacement(scope, rule);
    Ok(())
}
