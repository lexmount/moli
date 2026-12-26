use super::*;
use crate::web_api_interfaces;

#[cfg(test)]
thread_local! {
    static CSS_RULE_WRAPPER_CONSTRUCTION_COUNT: std::cell::Cell<usize> = const {
        std::cell::Cell::new(0)
    };
}

#[cfg(test)]
pub(crate) fn reset_css_rule_wrapper_construction_count_for_test() {
    CSS_RULE_WRAPPER_CONSTRUCTION_COUNT.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn css_rule_wrapper_construction_count_for_test() -> usize {
    CSS_RULE_WRAPPER_CONSTRUCTION_COUNT.with(std::cell::Cell::get)
}

pub(crate) fn note_css_rule_wrapper_construction() {
    #[cfg(test)]
    CSS_RULE_WRAPPER_CONSTRUCTION_COUNT.with(|count| count.set(count.get() + 1));
}

pub(crate) fn css_rule_nested_rules_slot_for_stylo_rule_type(
    rule_type: CssRuleType,
) -> Option<&'static str> {
    match rule_type {
        CssRuleType::Keyframes => Some(CSS_KEYFRAMES_RULE_RULES_SLOT),
        CssRuleType::Style => Some(CSS_STYLE_RULE_NESTED_RULES_SLOT),
        CssRuleType::Media
        | CssRuleType::Supports
        | CssRuleType::Container
        | CssRuleType::Scope
        | CssRuleType::LayerBlock
        | CssRuleType::StartingStyle
        | CssRuleType::Page => Some(CSS_AT_RULE_NESTED_RULES_SLOT),
        _ => None,
    }
}

pub(crate) fn build_css_generic_at_rule_object_from_stylo_rule_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stylo_rule_type: CssRuleType,
    parent_style_sheet: Option<v8::Local<'s, v8::Object>>,
    parent_rule: Option<v8::Local<'s, v8::Object>>,
) -> v8::Local<'s, v8::Object> {
    let prototype_name = css_at_rule_prototype_name_for_stylo_rule_type(stylo_rule_type);
    let rule_type = css_rule_type_from_stylo_rule_type(stylo_rule_type);
    let declaration = CssAtRuleDeclaration {
        rule_type,
        parent_rule,
        parent_style_sheet,
    };
    let object = bind_css_at_rule_declaration(
        scope,
        declaration,
        stylo_rule_type == CssRuleType::Keyframes,
    );
    web_api_interfaces::initialize(scope, object, prototype_name)
        .expect("CSS rule interface identity should initialize");
    if let Some(prototype) = global_constructor_prototype(scope, prototype_name) {
        let _ = object.set_prototype(scope, prototype.into());
    }
    object
}

pub(crate) fn css_rule_list_rule_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: v8::Local<'s, v8::Object>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<u32> {
    css_rule_list_materialized_entries(scope, rules)
        .into_iter()
        .find_map(|(index, candidate)| candidate.strict_equals(rule.into()).then_some(index))
}

pub(crate) fn stylo_rule_type_for_css_rule_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<CssRuleType> {
    css_rule_current_stylo_rule_type_from_object(scope, rule)
        .and_then(stylo_containing_rule_type_for_stylo_rule_type)
}

pub(crate) fn delete_css_rule_list_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: v8::Local<'s, v8::Object>,
    index: u32,
) {
    for (existing_index, rule) in css_rule_list_materialized_entries(scope, rules) {
        match existing_index.cmp(&index) {
            std::cmp::Ordering::Less => {}
            std::cmp::Ordering::Equal => {
                detach_css_rule_from_parent(scope, rule);
                delete_css_rule_list_materialized_rule(scope, rules, existing_index);
            }
            std::cmp::Ordering::Greater => {
                set_css_rule_list_materialized_rule(scope, rules, existing_index - 1, rule);
                delete_css_rule_list_materialized_rule(scope, rules, existing_index);
            }
        }
    }
}

pub(crate) fn detach_css_rule_from_parent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) {
    detach_css_rule_subtree(scope, rule, true);
    set_private_value(
        scope,
        rule,
        CSS_RULE_PARENT_RULE_SLOT,
        v8::null(scope).into(),
    );
    set_private_value(
        scope,
        rule,
        CSS_RULE_PARENT_STYLE_SHEET_SLOT,
        v8::null(scope).into(),
    );
    if let Some(sheet) = get_private_value(scope, rule, CSS_IMPORT_RULE_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        set_private_value(
            scope,
            sheet,
            CSS_STYLE_SHEET_OWNER_RULE_SLOT,
            v8::null(scope).into(),
        );
    }
}

fn detach_css_rule_subtree<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    root: v8::Local<'s, v8::Object>,
    clear_parent_style_sheet: bool,
) {
    let root_binding = css_rule_native_binding(scope, root)
        .map(crate::live_stylesheet::StylesheetRuleWrapperBinding::for_detached_subtree);
    let mut pending = vec![(root, root_binding)];
    while let Some((rule, binding)) = pending.pop() {
        if let Some(rule_type) = css_rule_current_stylo_rule_type_from_object(scope, rule)
            && let Some(slot) = css_rule_nested_rules_slot_for_stylo_rule_type(rule_type)
            && let Some(rules) = get_private_object(scope, rule, slot)
        {
            if clear_parent_style_sheet {
                bind_css_rule_list_to_parent(scope, rules, None, Some(rule));
            }
            for (index, child) in css_rule_list_materialized_entries(scope, rules) {
                let child_binding = binding
                    .as_ref()
                    .and_then(|binding| binding.child(index as usize));
                pending.push((child, child_binding));
            }
        }
        if let Some(binding) = binding {
            bind_native_css_rule_wrapper(scope, rule, binding)
                .expect("an isolated rule has a valid wrapper lease");
        }
        if clear_parent_style_sheet {
            set_private_value(
                scope,
                rule,
                CSS_RULE_PARENT_STYLE_SHEET_SLOT,
                v8::null(scope).into(),
            );
        }
    }
}

pub(crate) fn retire_css_rule_list_for_stylesheet_replacement<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: v8::Local<'s, v8::Object>,
) {
    for (_, rule) in css_rule_list_materialized_entries(scope, rules) {
        detach_css_rule_subtree(scope, rule, false);
    }
    reset_css_rule_list_materialized_items(scope, rules);
}

// Generated receiver checks run before these callbacks. Resolve registered
// native Proxies to the object that owns the rule's native slots.
pub(crate) fn css_rule_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> v8::Local<'s, v8::Object> {
    moli_webapi_declare::web_api_object_target(scope, args.this())
        .expect("CSS rule receiver was validated by the binding")
}

fn bind_css_at_rule_declaration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    declaration: CssAtRuleDeclaration<'s>,
    indexed_keyframes: bool,
) -> v8::Local<'s, v8::Object> {
    if !indexed_keyframes {
        return declaration
            .bind(scope)
            .expect("CSS at-rule declaration should bind");
    }
    let object = new_css_keyframes_rule_object(scope);
    declaration
        .bind_into(scope, object)
        .expect("CSSKeyframesRule declaration should bind into indexed wrapper");
    object
}

pub(crate) fn css_at_rule_prototype_name_for_stylo_rule_type(
    rule_type: CssRuleType,
) -> &'static str {
    match rule_type {
        CssRuleType::Import => "CSSImportRule",
        CssRuleType::Media => "CSSMediaRule",
        CssRuleType::CustomMedia => "CSSCustomMediaRule",
        CssRuleType::FontFace => "CSSFontFaceRule",
        CssRuleType::FontFeatureValues => "CSSFontFeatureValuesRule",
        CssRuleType::FontPaletteValues => "CSSFontPaletteValuesRule",
        CssRuleType::Keyframes => "CSSKeyframesRule",
        CssRuleType::Page => "CSSPageRule",
        CssRuleType::Namespace => "CSSNamespaceRule",
        CssRuleType::CounterStyle => "CSSCounterStyleRule",
        CssRuleType::Supports => "CSSSupportsRule",
        CssRuleType::LayerBlock => "CSSLayerBlockRule",
        CssRuleType::LayerStatement => "CSSLayerStatementRule",
        CssRuleType::Container => "CSSContainerRule",
        CssRuleType::Scope => "CSSScopeRule",
        CssRuleType::StartingStyle => "CSSStartingStyleRule",
        _ => "CSSRule",
    }
}

pub(crate) fn css_condition_rule_read_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<crate::live_stylesheet::LiveStylesheetConditionRuleRead> {
    css_rule_native_condition_read(scope, object)
}

pub(crate) fn css_layer_rule_read_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<crate::live_stylesheet::LiveStylesheetLayerRuleRead> {
    css_rule_native_layer_read(scope, object)
}

pub(crate) fn css_rule_current_stylo_rule_type_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<CssRuleType> {
    css_rule_native_rule_type(scope, object)
}

pub(crate) fn css_rule_type_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<u32> {
    if let Some(rule_type) = css_rule_current_stylo_rule_type_from_object(scope, object) {
        let css_rule_type = css_rule_type_from_stylo_rule_type(rule_type);
        if css_rule_type != CSS_RULE_UNKNOWN_RULE_TYPE {
            return Some(css_rule_type);
        }
    }
    web_api_interfaces::CSSRule::is_instance(scope, object).then_some(())?;
    Some(private_u32(scope, object, CSS_AT_RULE_TYPE_SLOT).unwrap_or(CSS_RULE_UNKNOWN_RULE_TYPE))
}

pub(crate) fn css_rule_type_from_stylo_rule_type(rule_type: CssRuleType) -> u32 {
    match rule_type {
        CssRuleType::Style => CSS_RULE_STYLE_RULE_TYPE,
        CssRuleType::Import => CSS_RULE_IMPORT_RULE_TYPE,
        CssRuleType::Media => CSS_RULE_MEDIA_RULE_TYPE,
        CssRuleType::FontFace => CSS_RULE_FONT_FACE_RULE_TYPE,
        CssRuleType::Page => CSS_RULE_PAGE_RULE_TYPE,
        CssRuleType::Keyframes => CSS_RULE_KEYFRAMES_RULE_TYPE,
        CssRuleType::Keyframe => CSS_RULE_KEYFRAME_RULE_TYPE,
        CssRuleType::Margin => CSS_RULE_MARGIN_RULE_TYPE,
        CssRuleType::Namespace => CSS_RULE_NAMESPACE_RULE_TYPE,
        CssRuleType::CounterStyle => CSS_RULE_COUNTER_STYLE_RULE_TYPE,
        CssRuleType::Supports => CSS_RULE_SUPPORTS_RULE_TYPE,
        CssRuleType::FontFeatureValues => CSS_RULE_FONT_FEATURE_VALUES_RULE_TYPE,
        CssRuleType::Container => CSS_RULE_CONTAINER_RULE_TYPE,
        _ => CSS_RULE_UNKNOWN_RULE_TYPE,
    }
}

pub(crate) fn css_rule_serialized_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> String {
    css_rule_current_css_text(scope, rule)
}

pub(crate) fn css_rule_type_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let value =
        css_rule_type_from_object(scope, instance.target()).unwrap_or(CSS_RULE_UNKNOWN_RULE_TYPE);
    rv.set(v8::Integer::new_from_unsigned(scope, value).into());
}

pub(crate) fn css_rule_parent_rule_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set(
        get_private_value(scope, instance.target(), CSS_RULE_PARENT_RULE_SLOT)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

pub(crate) fn css_rule_current_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> String {
    css_rule_native_css_text(scope, rule).unwrap_or_default()
}

pub(crate) fn css_condition_rule_condition_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let condition_text = css_condition_rule_read_from_object(scope, instance.target())
        .map(|view| view.condition_text)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &condition_text));
}

pub(crate) fn css_container_rule_container_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let name = css_condition_rule_read_from_object(scope, instance.target())
        .filter(|view| view.rule_type == CssRuleType::Container)
        .filter(|view| view.container_conditions.len() == 1)
        .and_then(|view| view.container_conditions.into_iter().next())
        .map(|condition| condition.name)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &name));
}

pub(crate) fn css_container_rule_container_query_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let query = css_condition_rule_read_from_object(scope, instance.target())
        .filter(|view| view.rule_type == CssRuleType::Container)
        .filter(|view| view.container_conditions.len() == 1)
        .and_then(|view| view.container_conditions.into_iter().next())
        .map(|condition| condition.query)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &query));
}

pub(crate) fn css_container_rule_conditions_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let conditions = css_condition_rule_read_from_object(scope, instance.target())
        .filter(|view| view.rule_type == CssRuleType::Container)
        .map(|view| view.container_conditions)
        .unwrap_or_default();
    // WebIDL converts each fresh dictionary and FrozenArray in the getter's
    // realm. Use data properties so authored prototype setters cannot run.
    let mut values = Vec::with_capacity(conditions.len());
    for condition in conditions {
        let dictionary = v8::Object::new(scope);
        for (name, value) in [("name", condition.name), ("query", condition.query)] {
            let key = v8str(scope, name);
            let value = v8_dynamic_string_value(scope, &value);
            if dictionary.create_data_property(scope, key.into(), value) != Some(true) {
                return;
            }
        }
        values.push(dictionary.into());
    }
    let array = v8::Array::new_with_elements(scope, &values);
    if array.set_integrity_level(scope, v8::IntegrityLevel::Frozen) != Some(true) {
        return;
    }
    rv.set(array.into());
}

pub(crate) fn css_layer_block_rule_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let name = css_layer_rule_read_from_object(scope, instance.target())
        .filter(|view| view.rule_type == CssRuleType::LayerBlock)
        .and_then(|view| view.name)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &name));
}

pub(crate) fn css_layer_statement_rule_name_list_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let names = css_layer_rule_read_from_object(scope, instance.target())
        .filter(|view| view.rule_type == CssRuleType::LayerStatement)
        .map(|view| view.names)
        .unwrap_or_default();
    rv.set(v8_string_array(scope, &names).into());
}

pub(crate) fn css_scope_rule_start_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let start = css_condition_rule_read_from_object(scope, instance.target())
        .filter(|view| view.rule_type == CssRuleType::Scope)
        .and_then(|view| view.scope_start);
    match start {
        Some(start) => rv.set(v8_dynamic_string_value(scope, &start)),
        None => rv.set(v8::null(scope).into()),
    }
}

pub(crate) fn css_scope_rule_end_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let end = css_condition_rule_read_from_object(scope, instance.target())
        .filter(|view| view.rule_type == CssRuleType::Scope)
        .and_then(|view| view.scope_end);
    match end {
        Some(end) => rv.set(v8_dynamic_string_value(scope, &end)),
        None => rv.set(v8::null(scope).into()),
    }
}
