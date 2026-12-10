use super::*;
use crate::live_stylesheet::{NativeStylesheetRule, StylesheetRuleWrapperBinding};
use style::{
    Namespace, Prefix,
    servo_arc::Arc,
    shared_lock::SharedRwLock,
    stylesheets::keyframes_rule::Keyframe,
    stylesheets::{AllowImportRules, CssRuleTypes, CssRules, Namespaces, StylesheetContents},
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
    let lock = SharedRwLock::new();
    let mut contents = detached_rule_parse_contents(scope, parent_rule, &lock);
    Arc::get_mut(&mut contents)
        .expect("the rule parsing stylesheet has a single owner")
        .namespaces = Namespaces {
        default: selector_context
            .default_namespace_uri
            .as_deref()
            .map(Namespace::from),
        prefixes: selector_context
            .namespace_prefixes
            .iter()
            .map(|(prefix, uri)| (Prefix::from(prefix.as_str()), Namespace::from(uri.as_str())))
            .collect(),
    };
    // Nested rules use body-state parsing. The insertion index belongs to the
    // retained entries, which the parser does not need to reconstruct.
    let rule = CssRules(Vec::new()).parse_rule_for_insert(
        &lock,
        rule_text,
        &contents,
        0,
        CssRuleTypes::from_bits(containing_rule_type_bits),
        stylo_parse_relative_rule_type(style_rule_context),
        None,
        AllowImportRules::No,
    )?;
    insert_detached_rule_snapshot(
        scope,
        parent_rule,
        rules,
        index,
        StylesheetRuleWrapperBinding::for_detached_rule(NativeStylesheetRule::Css(rule), lock),
    )
}

pub(crate) fn apply_detached_keyframe_rule_insert_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
    rule_text: &str,
    index: u32,
) -> Result<(), CssRuleInsertError> {
    record_detached_rule_mutation();
    let lock = SharedRwLock::new();
    let contents = detached_rule_parse_contents(scope, parent_rule, &lock);
    let rule =
        Keyframe::parse(rule_text, &contents, &lock).map_err(|_| CssRuleInsertError::Syntax)?;
    insert_detached_rule_snapshot(
        scope,
        parent_rule,
        rules,
        index,
        StylesheetRuleWrapperBinding::for_detached_rule(NativeStylesheetRule::Keyframe(rule), lock),
    )
}

fn detached_rule_parse_contents<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
    lock: &SharedRwLock,
) -> Arc<StylesheetContents> {
    with_rule_declaration_context(scope, parent_rule, CssRuleType::Style, |context| {
        StylesheetContents::from_str(
            "",
            context.url_data.clone(),
            context.stylesheet_origin,
            lock,
            None,
            None,
            context.quirks_mode,
            AllowImportRules::No,
            None,
        )
    })
}

fn insert_detached_rule_snapshot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
    index: u32,
    binding: StylesheetRuleWrapperBinding,
) -> Result<(), CssRuleInsertError> {
    let mut entries = detached_rule_list_entries(scope, rules)?;
    if index as usize > entries.len() {
        return Err(CssRuleInsertError::IndexSize);
    }
    let encoded = encode_rule_snapshot(scope, &binding.snapshot(), Some(&binding));
    entries.insert(index as usize, encoded.into());
    insert_css_rule_list_unmaterialized_rule(scope, rules, index);
    rebind_detached_rule_list(scope, parent_rule, rules, &entries);
    Ok(())
}

pub(crate) fn apply_detached_rule_delete_mutation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
    index: u32,
) -> Result<(), CssRuleInsertError> {
    record_detached_rule_mutation();
    let mut entries = detached_rule_list_entries(scope, rules)?;
    if index as usize >= entries.len() {
        return Err(CssRuleInsertError::IndexSize);
    }
    entries.remove(index as usize);
    delete_css_rule_list_rule(scope, rules, index);
    rebind_detached_rule_list(scope, parent_rule, rules, &entries);
    Ok(())
}

fn detached_rule_list_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: v8::Local<'s, v8::Object>,
) -> Result<Vec<v8::Local<'s, v8::Value>>, CssRuleInsertError> {
    let length = css_rule_list_length(scope, rules);
    if length == 0 {
        return Ok(Vec::new());
    }
    let snapshots = css_rule_list_detached_snapshot_array(scope, rules)
        .filter(|snapshots| snapshots.length() == length)
        .ok_or(CssRuleInsertError::InvalidState)?;
    // The encoded entries own the declarations of unmaterialized rules.
    (0..length)
        .map(|index| {
            snapshots
                .get_index(scope, index)
                .ok_or(CssRuleInsertError::InvalidState)
        })
        .collect()
}

fn rebind_detached_rule_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
    rules: v8::Local<'s, v8::Object>,
    entries: &[v8::Local<'s, v8::Value>],
) {
    let parent_style_sheet =
        get_private_object(scope, parent_rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT);
    let snapshots = v8::Array::new_with_elements(scope, entries);
    bind_css_rule_list_to_detached_snapshot_array(
        scope,
        rules,
        parent_style_sheet,
        Some(parent_rule),
        snapshots,
    );
}
