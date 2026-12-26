use super::*;

pub(crate) fn css_grouping_rule_css_rules_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set(css_grouping_rule_rules_array(scope, instance.target()).into());
}

pub(crate) fn css_grouping_rule_rules_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let slot = css_rule_current_stylo_rule_type_from_object(scope, rule)
        .and_then(css_rule_nested_rules_slot_for_stylo_rule_type)
        .unwrap_or(CSS_AT_RULE_NESTED_RULES_SLOT);
    if let Some(existing) = get_private_value(scope, rule, slot)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        install_css_rule_list_surface(scope, existing);
        return existing;
    }
    let rules = new_css_rule_list_object(scope);
    initialize_native_css_rule_child_list(scope, rule, rules);
    set_private_value(scope, rule, slot, rules.into());
    rules
}

pub(crate) fn css_keyframes_rule_css_rules_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let this = css_rule_receiver(scope, &args);
    let rules = css_keyframes_rule_rules_array(scope, this);
    rv.set(rules.into());
}

pub(crate) fn css_keyframes_rule_rules_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(existing) = get_private_value(scope, rule, CSS_KEYFRAMES_RULE_RULES_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        return existing;
    }
    let creation_context = rule
        .get_creation_context(scope)
        .expect("CSSKeyframesRule has a creation context");
    if creation_context == scope.get_current_context() {
        return css_keyframes_rule_rules_array_in_current_context(scope, rule);
    }
    let rules = {
        let target_scope = &mut v8::ContextScope::new(scope, creation_context);
        let rules = css_keyframes_rule_rules_array_in_current_context(target_scope, rule);
        v8::Global::new(target_scope, rules)
    };
    v8::Local::new(scope, &rules)
}

fn css_keyframes_rule_rules_array_in_current_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let rules = new_css_rule_list_object(scope);
    initialize_native_css_rule_child_list(scope, rule, rules);
    set_private_value(scope, rule, CSS_KEYFRAMES_RULE_RULES_SLOT, rules.into());
    rules
}

pub(crate) fn css_grouping_rule_insert_rule_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let this = instance.target();
    let rules = css_grouping_rule_rules_array(scope, this);
    let rules_len = css_rule_list_length(scope, rules);
    let Some(parsed) = parse_grouping_rule_insert_rule_args(scope, &args, rules_len) else {
        return;
    };
    let parent_style_sheet = get_private_value(scope, this, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let selector_context = parent_style_sheet
        .map(|sheet| css_style_sheet_selector_namespace_context(scope, sheet))
        .unwrap_or_default();
    let style_rule_context = css_style_rule_selector_context_for_parent_rule(scope, Some(this));
    if let Some(containing_rule_type_bits) =
        stylo_containing_rule_type_bits_for_parent_rule(scope, this)
    {
        let attached_rule = parent_style_sheet.and_then(|sheet| {
            css_rule_attached_native_path(scope, this, sheet).map(|path| (sheet, path))
        });
        if let Some((sheet, path)) = attached_rule {
            if let Err(error) = apply_live_stylesheet_nested_rule_insert_mutation(
                scope,
                rules,
                &parsed.rule,
                parsed.index,
                sheet,
                &path,
                style_rule_context,
                containing_rule_type_bits,
            ) {
                throw_insert_rule_error(scope, error);
                return;
            }
            rv.set(v8::Integer::new(scope, parsed.index as i32).into());
            return;
        }

        if let Err(error) = apply_detached_nested_rule_insert_mutation(
            scope,
            this,
            rules,
            &parsed.rule,
            parsed.index,
            &selector_context,
            style_rule_context,
            containing_rule_type_bits,
        ) {
            throw_insert_rule_error(scope, error);
            return;
        }
        rv.set(v8::Integer::new(scope, parsed.index as i32).into());
        return;
    }
    throw_insert_rule_error(scope, CssRuleInsertError::HierarchyRequest);
}

pub(crate) fn css_grouping_rule_delete_rule_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CssGroupingRuleDeleteRuleArgs>(scope, &args) else {
        return;
    };
    let this = instance.target();
    let rules = css_grouping_rule_rules_array(scope, this);
    if parsed.index >= css_rule_list_length(scope, rules) {
        webidl::throw_index_size_error(scope);
        return;
    }
    let parent_style_sheet = get_private_value(scope, this, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    if stylo_containing_rule_type_bits_for_parent_rule(scope, this).is_some() {
        let attached_rule = parent_style_sheet.and_then(|sheet| {
            css_rule_attached_native_path(scope, this, sheet).map(|path| (sheet, path))
        });
        if let Some((sheet, path)) = attached_rule {
            if let Err(error) = apply_live_stylesheet_nested_rule_delete_mutation(
                scope,
                rules,
                parsed.index,
                sheet,
                &path,
            ) {
                throw_delete_rule_error(scope, error);
                return;
            }
            rv.set_undefined();
            return;
        }

        if let Err(error) = apply_detached_rule_delete_mutation(scope, this, rules, parsed.index) {
            throw_delete_rule_error(scope, error);
            return;
        }
        rv.set_undefined();
        return;
    }
    throw_delete_rule_error(scope, CssRuleInsertError::HierarchyRequest);
}

pub(crate) fn css_keyframes_rule_append_rule_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CssKeyframesRuleAppendRuleArgs>(scope, &args) else {
        return;
    };
    let this = css_rule_receiver(scope, &args);
    let rules = css_keyframes_rule_rules_array(scope, this);
    let parent_style_sheet = get_private_value(scope, this, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let index = css_rule_list_length(scope, rules);
    let attached_rule = parent_style_sheet.and_then(|sheet| {
        css_rule_attached_native_path(scope, this, sheet).map(|path| (sheet, path))
    });
    let result = if let Some((sheet, path)) = attached_rule {
        apply_live_stylesheet_keyframe_rule_insert_mutation(
            scope,
            rules,
            &parsed.rule,
            index,
            sheet,
            &path,
        )
    } else {
        apply_detached_keyframe_rule_insert_mutation(scope, this, rules, &parsed.rule, index)
    };
    match result {
        // Unlike CSSStyleSheet.insertRule, appendRule ignores invalid CSS.
        Ok(()) | Err(CssRuleInsertError::Syntax) => rv.set_undefined(),
        Err(error) => throw_insert_rule_error(scope, error),
    }
}

pub(crate) fn css_keyframes_rule_delete_rule_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CssKeyframesRuleDeleteRuleArgs>(scope, &args) else {
        return;
    };
    let this = css_rule_receiver(scope, &args);
    let rules = css_keyframes_rule_rules_array(scope, this);
    if let Some(index) = find_css_keyframe_rule_index(scope, this, &parsed.key) {
        let parent_style_sheet = get_private_value(scope, this, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
        let attached_rule = parent_style_sheet.and_then(|sheet| {
            css_rule_attached_native_path(scope, this, sheet).map(|path| (sheet, path))
        });
        if let Some((sheet, path)) = attached_rule {
            if let Err(error) = apply_live_stylesheet_keyframe_rule_delete_mutation(
                scope, rules, index, sheet, &path,
            ) {
                throw_delete_rule_error(scope, error);
                return;
            }
            rv.set_undefined();
            return;
        }

        if let Err(error) = apply_detached_rule_delete_mutation(scope, this, rules, index) {
            throw_delete_rule_error(scope, error);
            return;
        }
        rv.set_undefined();
        return;
    }
    rv.set_undefined();
}

pub(crate) fn css_keyframes_rule_find_rule_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<CssKeyframesRuleFindRuleArgs>(scope, &args) else {
        return;
    };
    let this = css_rule_receiver(scope, &args);
    let rules = css_keyframes_rule_rules_array(scope, this);
    if let Some(index) = find_css_keyframe_rule_index(scope, this, &parsed.key)
        && let Some(rule) = css_rule_list_item(scope, rules, index)
    {
        rv.set(rule.into());
        return;
    }
    rv.set(v8::null(scope).into());
}

pub(crate) fn css_keyframes_rule_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let this = css_rule_receiver(scope, &args);
    let name = css_rule_native_keyframes_name(scope, this).unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &name));
}

pub(crate) fn css_keyframes_rule_name_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(name) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSKeyframesRule", "name")
    else {
        return;
    };
    let this = css_rule_receiver(scope, &args);
    apply_css_keyframes_rule_name_mutation(scope, this, &name);
}
