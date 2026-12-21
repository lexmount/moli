use super::*;
use crate::webidl_iterator::{
    MaplikeWebIdlIteratorMethod, call_maplike_webidl_for_each, new_maplike_webidl_iterator,
};

pub(crate) fn css_property_rule_view_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<CssPropertyRuleView> {
    css_rule_native_property_rule_read(scope, object)
}

pub(crate) fn css_font_face_rule_view_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<CssFontFaceRuleView> {
    css_rule_native_font_face_rule_read(scope, object)
}

pub(crate) fn css_font_face_rule_style_text_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    if let Some(view) = css_rule_native_font_face_rule_read(scope, object) {
        return Some(view.style_text);
    }
    css_font_face_rule_view_from_object(scope, object).map(|view| view.style_text)
}

#[cfg(test)]
pub(crate) fn css_page_rule_view_from_css_text(css_text: &str) -> Option<CssPageRuleView> {
    parse_page_rule_view_with_stylo(css_text)
}

pub(crate) fn css_page_rule_read_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<crate::live_stylesheet::LiveStylesheetPageRuleRead> {
    css_rule_native_page_read(scope, object)
}

pub(crate) fn css_page_margin_rule_view_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<CssMarginRuleView> {
    css_rule_native_margin_rule_read(scope, object)
}

pub(crate) fn css_font_feature_values_rule_view_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<CssFontFeatureValuesRuleView> {
    css_rule_native_font_feature_values_rule_read(scope, object)
}

pub(crate) fn sync_css_font_feature_values_rule_slots_from_stylo_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    view: &CssFontFeatureValuesRuleView,
) {
    sync_font_feature_values_map_slot(
        scope,
        rule,
        CSS_FONT_FEATURE_VALUES_RULE_ANNOTATION_SLOT,
        &view.annotation,
    );
    sync_font_feature_values_map_slot(
        scope,
        rule,
        CSS_FONT_FEATURE_VALUES_RULE_ORNAMENTS_SLOT,
        &view.ornaments,
    );
    sync_font_feature_values_map_slot(
        scope,
        rule,
        CSS_FONT_FEATURE_VALUES_RULE_STYLISTIC_SLOT,
        &view.stylistic,
    );
    sync_font_feature_values_map_slot(
        scope,
        rule,
        CSS_FONT_FEATURE_VALUES_RULE_STYLESET_SLOT,
        &view.styleset,
    );
    sync_font_feature_values_map_slot(
        scope,
        rule,
        CSS_FONT_FEATURE_VALUES_RULE_CHARACTER_VARIANT_SLOT,
        &view.character_variant,
    );
    sync_font_feature_values_map_slot(
        scope,
        rule,
        CSS_FONT_FEATURE_VALUES_RULE_SWASH_SLOT,
        &view.swash,
    );
}

pub(crate) fn sync_css_font_feature_values_rule_slots_from_current_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) {
    if let Some(view) = css_font_feature_values_rule_view_from_object(scope, rule) {
        sync_css_font_feature_values_rule_slots_from_stylo_view(scope, rule, &view);
    }
}

pub(crate) fn css_namespace_rule_text_for_stylo_context(prefix: Option<&str>, uri: &str) -> String {
    let uri = serialize_css_string(uri);
    match prefix {
        Some(prefix) if !prefix.is_empty() => {
            let prefix = serialize_css_identifier(prefix);
            format!("@namespace {prefix} url({uri});")
        }
        _ => format!("@namespace url({uri});"),
    }
}

pub(crate) fn css_style_rule_selector_namespace_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> CssomSelectorNamespaceContext {
    get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        .map(|sheet| css_style_sheet_selector_namespace_context(scope, sheet))
        .unwrap_or_default()
}

pub(crate) fn build_css_font_feature_values_rule_object_from_stylo_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    view: CssFontFeatureValuesRuleView,
    parent_style_sheet: Option<v8::Local<'s, v8::Object>>,
    parent_rule: Option<v8::Local<'s, v8::Object>>,
) -> v8::Local<'s, v8::Object> {
    let object = CssFontFeatureValuesRuleDeclaration {
        parent_rule,
        parent_style_sheet,
    }
    .bind(scope)
    .expect("CSSFontFeatureValuesRule declaration should bind");
    set_font_feature_values_map_slot(
        scope,
        object,
        CSS_FONT_FEATURE_VALUES_RULE_ANNOTATION_SLOT,
        &view.annotation,
    );
    set_font_feature_values_map_slot(
        scope,
        object,
        CSS_FONT_FEATURE_VALUES_RULE_ORNAMENTS_SLOT,
        &view.ornaments,
    );
    set_font_feature_values_map_slot(
        scope,
        object,
        CSS_FONT_FEATURE_VALUES_RULE_STYLISTIC_SLOT,
        &view.stylistic,
    );
    set_font_feature_values_map_slot(
        scope,
        object,
        CSS_FONT_FEATURE_VALUES_RULE_STYLESET_SLOT,
        &view.styleset,
    );
    set_font_feature_values_map_slot(
        scope,
        object,
        CSS_FONT_FEATURE_VALUES_RULE_CHARACTER_VARIANT_SLOT,
        &view.character_variant,
    );
    set_font_feature_values_map_slot(
        scope,
        object,
        CSS_FONT_FEATURE_VALUES_RULE_SWASH_SLOT,
        &view.swash,
    );
    object
}

pub(crate) fn css_import_rule_view_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<CssImportRuleView> {
    css_rule_native_import_rule_read(scope, object)
}

pub(crate) fn css_namespace_rule_view_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<CssNamespaceRuleView> {
    css_rule_native_namespace_rule_read(scope, object)
}

pub(crate) fn css_style_rule_current_has_nested_rules<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> bool {
    css_rule_native_style_has_child_rules(scope, rule).unwrap_or(false)
}

pub(crate) fn css_style_rule_style_text_has_nested_rules_with_stylo_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    style_text: &str,
) -> Option<bool> {
    let rule_snapshots = css_style_rule_block_with_stylo_context(scope, rule, style_text)?.rules;
    Some(css_rule_snapshots_contain_nested_rules(&rule_snapshots))
}

pub(crate) fn css_style_rule_block_with_stylo_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    style_text: &str,
) -> Option<CssDetachedRuleListMutation> {
    let parent_style_sheet = get_private_value(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let style_rule_context = css_style_rule_selector_context_for_parent_rule(scope, Some(rule));
    css_nested_rule_block_with_stylo_context(
        scope,
        parent_style_sheet,
        rule,
        style_text,
        CssRuleType::Style,
        style_rule_context,
        true,
    )
}

pub(crate) fn set_font_feature_values_map_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
    entries: &[CssFontFeatureValueEntryView],
) {
    let backing = v8::Map::new(scope);
    let Some(map) = new_css_font_feature_values_map(scope, backing) else {
        return;
    };
    set_font_feature_values_map_metadata(scope, map, object, slot);
    for entry in entries {
        let Some(key) = v8_string(scope, &entry.name) else {
            continue;
        };
        let value = font_feature_values_u32_array(scope, &entry.values);
        let _ = backing.set(scope, key.into(), value.into());
    }
    set_private_value(scope, object, slot, map.into());
}

pub(crate) fn sync_font_feature_values_map_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    slot: &'static str,
    entries: &[CssFontFeatureValueEntryView],
) {
    let Some(map) = get_private_value(scope, object, slot)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        set_font_feature_values_map_slot(scope, object, slot, entries);
        return;
    };
    let Some(backing) = css_font_feature_values_map_backing(scope, map) else {
        set_font_feature_values_map_slot(scope, object, slot, entries);
        return;
    };
    backing.clear();
    set_font_feature_values_map_metadata(scope, map, object, slot);
    for entry in entries {
        let Some(key) = v8_string(scope, &entry.name) else {
            continue;
        };
        let value = font_feature_values_u32_array(scope, &entry.values);
        let _ = backing.set(scope, key.into(), value.into());
    }
}

pub(crate) fn set_font_feature_values_map_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Object>,
    rule: v8::Local<'s, v8::Object>,
    slot: &'static str,
) {
    set_private_value(
        scope,
        map,
        CSS_FONT_FEATURE_VALUES_MAP_OWNER_RULE_SLOT,
        rule.into(),
    );
    set_private_string(scope, map, CSS_FONT_FEATURE_VALUES_MAP_GROUP_SLOT, slot);
}

pub(crate) fn font_feature_values_u32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: &[u32],
) -> v8::Local<'s, v8::Array> {
    serialize_v8_array(scope, values).unwrap_or_else(|| v8::Array::new(scope, 0))
}

pub(crate) fn normalized_font_feature_values_map_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Array>> {
    if let Ok(array) = v8::Local::<v8::Array>::try_from(value) {
        let mut normalized = Vec::with_capacity(array.length() as usize);
        for index in 0..array.length() {
            let value = array.get_index(scope, index)?.uint32_value(scope)?;
            normalized.push(value);
        }
        return serialize_v8_array(scope, normalized.as_slice());
    }
    let value = value.uint32_value(scope)?;
    serialize_v8_array(scope, [value])
}

pub(crate) fn font_feature_values_map_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: v8::Local<'s, v8::Array>,
) -> Option<Vec<u32>> {
    let mut normalized = Vec::with_capacity(values.length() as usize);
    for index in 0..values.length() {
        normalized.push(values.get_index(scope, index)?.uint32_value(scope)?);
    }
    Some(normalized)
}

pub(crate) fn font_feature_values_map_group(
    slot: &str,
) -> Option<crate::live_stylesheet::FontFeatureValuesMapGroup> {
    use crate::live_stylesheet::FontFeatureValuesMapGroup;

    match slot {
        CSS_FONT_FEATURE_VALUES_RULE_ANNOTATION_SLOT => Some(FontFeatureValuesMapGroup::Annotation),
        CSS_FONT_FEATURE_VALUES_RULE_ORNAMENTS_SLOT => Some(FontFeatureValuesMapGroup::Ornaments),
        CSS_FONT_FEATURE_VALUES_RULE_STYLISTIC_SLOT => Some(FontFeatureValuesMapGroup::Stylistic),
        CSS_FONT_FEATURE_VALUES_RULE_STYLESET_SLOT => Some(FontFeatureValuesMapGroup::Styleset),
        CSS_FONT_FEATURE_VALUES_RULE_CHARACTER_VARIANT_SLOT => {
            Some(FontFeatureValuesMapGroup::CharacterVariant)
        }
        CSS_FONT_FEATURE_VALUES_RULE_SWASH_SLOT => Some(FontFeatureValuesMapGroup::Swash),
        _ => None,
    }
}

pub(crate) fn style_rule_text_from_snapshot(
    snapshot: &CssRuleSnapshot,
    selector_context: &CssomSelectorNamespaceContext,
    rule_context: StyleRuleSelectorContext,
) -> Option<CssStyleRuleTextParts> {
    if snapshot.rule_type != CssRuleType::Style {
        return None;
    }
    let selector_text = canonicalize_cssom_style_rule_selector_text(
        snapshot.selector_text.as_deref()?,
        &selector_context.style_rule_namespace_context(),
        rule_context,
    )
    .ok()?;
    let style_text = style_rule_snapshot_style_text(snapshot)?;
    let css_text = if snapshot.child_rules.is_empty() {
        serialize_style_rule_css_text_with_context(&selector_text, &style_text, selector_context)
    } else {
        serialize_nested_style_rule_css_text_from_block(&selector_text, &style_text)
    };
    Some(CssStyleRuleTextParts {
        css_text,
        selector_text,
        style_text,
    })
}

pub(crate) fn style_rule_snapshot_style_text(snapshot: &CssRuleSnapshot) -> Option<String> {
    let declaration_text = snapshot.declaration_text.as_deref()?.trim();
    Some(style_rule_snapshot_style_text_from_parts(
        declaration_text,
        &snapshot.child_rules,
    ))
}

pub(crate) fn style_rule_snapshot_style_text_from_parts(
    declaration_text: &str,
    child_rules: &[CssRuleSnapshot],
) -> String {
    let declaration_text = declaration_text.trim();
    if child_rules.is_empty() {
        return declaration_text.to_owned();
    }
    let child_rule_text = child_rules
        .iter()
        .map(|rule| rule.css_text.trim())
        .filter(|css_text| !css_text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    match (declaration_text, child_rule_text.trim()) {
        ("", "") => String::new(),
        (declarations, "") => declarations.to_owned(),
        ("", children) => children.to_owned(),
        (declarations, children) => format!("{declarations}\n{children}"),
    }
}

pub(crate) fn keyframe_rule_text_from_snapshot(
    snapshot: &CssRuleSnapshot,
) -> Option<CssStyleRuleTextParts> {
    if snapshot.rule_type != CssRuleType::Keyframe {
        return None;
    }
    let selector_text =
        normalize_keyframe_selector_text_with_stylo(snapshot.selector_text.as_deref()?)?;
    let style_text = snapshot.declaration_text.clone()?;
    Some(CssStyleRuleTextParts {
        css_text: snapshot.css_text.clone(),
        selector_text,
        style_text,
    })
}

pub(crate) fn nested_style_rule_block_text_if_has_rules(
    style_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
) -> Option<String> {
    let mutation = nested_style_rule_block_with_selector_context(
        style_text,
        selector_context,
        StyleRuleSelectorContext::Nested,
    )?;
    css_rule_snapshots_contain_nested_rules(&mutation.rules)
        .then(|| nested_rule_block_text_from_stylo_mutation(mutation))
}

pub(crate) fn css_font_feature_values_rule_font_family_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let font_family = css_font_feature_values_rule_view_from_object(scope, args.this())
        .map(|view| view.font_family)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &font_family));
}

pub(crate) fn css_font_feature_values_rule_font_family_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(font_family) = cssom_dom_string_property_value(
        scope,
        args.get(0),
        "CSSFontFeatureValuesRule",
        "fontFamily",
    ) else {
        return;
    };
    let (_, native_families) =
        normalize_cssom_font_feature_values_families(&font_family).into_parts();
    if apply_css_font_feature_values_rule_font_family_mutation(scope, args.this(), native_families)
    {
        rv.set_undefined();
        return;
    }
    sync_css_font_feature_values_rule_slots_from_current_rule(scope, args.this());
    rv.set_undefined();
}

pub(crate) fn css_font_feature_values_rule_annotation_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    css_font_feature_values_rule_map_getter(
        scope,
        args,
        rv,
        CSS_FONT_FEATURE_VALUES_RULE_ANNOTATION_SLOT,
    );
}

pub(crate) fn css_font_feature_values_rule_ornaments_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    css_font_feature_values_rule_map_getter(
        scope,
        args,
        rv,
        CSS_FONT_FEATURE_VALUES_RULE_ORNAMENTS_SLOT,
    );
}

pub(crate) fn css_font_feature_values_rule_stylistic_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    css_font_feature_values_rule_map_getter(
        scope,
        args,
        rv,
        CSS_FONT_FEATURE_VALUES_RULE_STYLISTIC_SLOT,
    );
}

pub(crate) fn css_font_feature_values_rule_styleset_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    css_font_feature_values_rule_map_getter(
        scope,
        args,
        rv,
        CSS_FONT_FEATURE_VALUES_RULE_STYLESET_SLOT,
    );
}

pub(crate) fn css_font_feature_values_rule_character_variant_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    css_font_feature_values_rule_map_getter(
        scope,
        args,
        rv,
        CSS_FONT_FEATURE_VALUES_RULE_CHARACTER_VARIANT_SLOT,
    );
}

pub(crate) fn css_font_feature_values_rule_swash_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    css_font_feature_values_rule_map_getter(
        scope,
        args,
        rv,
        CSS_FONT_FEATURE_VALUES_RULE_SWASH_SLOT,
    );
}

pub(crate) fn css_font_feature_values_rule_map_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
    slot: &'static str,
) {
    if let Some(map) = get_private_value(scope, args.this(), slot) {
        rv.set(map);
        return;
    }
    if let Some(view) = css_font_feature_values_rule_view_from_object(scope, args.this()) {
        sync_css_font_feature_values_rule_slots_from_stylo_view(scope, args.this(), &view);
        if let Some(map) = get_private_value(scope, args.this(), slot) {
            rv.set(map);
            return;
        }
    }
    let Some(map) = new_css_font_feature_values_map(scope, v8::Map::new(scope)) else {
        rv.set_undefined();
        return;
    };
    set_font_feature_values_map_metadata(scope, map, args.this(), slot);
    set_private_value(scope, args.this(), slot, map.into());
    rv.set(map.into());
}

pub(crate) fn css_property_rule_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let name = css_property_rule_view_from_object(scope, args.this())
        .map(|view| view.name)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &name));
}

pub(crate) fn css_property_rule_syntax_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let syntax = css_property_rule_view_from_object(scope, args.this())
        .map(|view| view.syntax)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &syntax));
}

pub(crate) fn css_property_rule_inherits_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let inherits =
        css_property_rule_view_from_object(scope, args.this()).is_some_and(|view| view.inherits);
    rv.set_bool(inherits);
}

pub(crate) fn css_property_rule_initial_value_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let initial =
        css_property_rule_view_from_object(scope, args.this()).and_then(|view| view.initial_value);
    if let Some(initial) = initial {
        rv.set(v8_dynamic_string_value(scope, &initial));
    } else {
        rv.set(v8::null(scope).into());
    }
}

pub(crate) fn css_font_feature_values_map_set_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(backing) = require_css_font_feature_values_map_backing(scope, args.this(), "set")
    else {
        return;
    };
    let Some((name, key)) = css_font_feature_values_map_key(scope, &args, "set") else {
        return;
    };
    let Some(value) = normalized_font_feature_values_map_value(scope, args.get(1)) else {
        return;
    };
    let values = font_feature_values_map_values(scope, value);
    if backing.set(scope, key.into(), value.into()).is_none() {
        return;
    }
    let Some(values) = values else {
        rv.set_undefined();
        return;
    };
    let Some((rule, slot, group)) = css_font_feature_values_map_owner(scope, args.this()) else {
        rv.set_undefined();
        return;
    };
    if !font_feature_values_map_values_are_supported(&slot, &values) {
        rv.set_undefined();
        return;
    }
    if apply_css_font_feature_values_rule_map_entry_mutation(scope, rule, group, &name, &values) {
        rv.set_undefined();
        return;
    }
    sync_css_font_feature_values_rule_slots_from_current_rule(scope, rule);
    rv.set_undefined();
}

fn css_font_feature_values_map_owner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    map: v8::Local<'s, v8::Object>,
) -> Option<(
    v8::Local<'s, v8::Object>,
    String,
    crate::live_stylesheet::FontFeatureValuesMapGroup,
)> {
    let rule = get_private_value(scope, map, CSS_FONT_FEATURE_VALUES_MAP_OWNER_RULE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;
    let slot = private_string(scope, map, CSS_FONT_FEATURE_VALUES_MAP_GROUP_SLOT);
    let group = font_feature_values_map_group(&slot)?;
    Some((rule, slot, group))
}

fn require_css_font_feature_values_map_backing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &str,
) -> Option<v8::Local<'s, v8::Map>> {
    css_font_feature_values_map_backing(scope, receiver).or_else(|| {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{member}' on 'CSSFontFeatureValuesMap': Illegal invocation."
            ),
        );
        None
    })
}

fn css_font_feature_values_map_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    member: &'static str,
) -> Option<(String, v8::Local<'s, v8::String>)> {
    let name =
        cssom_dom_string_property_value(scope, args.get(0), "CSSFontFeatureValuesMap", member)?;
    let key = v8_string(scope, &name)?;
    Some((name, key))
}

pub(crate) fn css_font_feature_values_map_size_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(backing) = require_css_font_feature_values_map_backing(scope, args.this(), "get size")
    else {
        return;
    };
    rv.set_uint32(backing.size().min(u32::MAX as usize) as u32);
}

pub(crate) fn css_font_feature_values_map_get_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(backing) = require_css_font_feature_values_map_backing(scope, args.this(), "get")
    else {
        return;
    };
    let Some((_, key)) = css_font_feature_values_map_key(scope, &args, "get") else {
        return;
    };
    rv.set(
        backing
            .get(scope, key.into())
            .unwrap_or_else(|| v8::undefined(scope).into()),
    );
}

pub(crate) fn css_font_feature_values_map_has_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(backing) = require_css_font_feature_values_map_backing(scope, args.this(), "has")
    else {
        return;
    };
    let Some((_, key)) = css_font_feature_values_map_key(scope, &args, "has") else {
        return;
    };
    rv.set_bool(backing.has(scope, key.into()).unwrap_or(false));
}

pub(crate) fn css_font_feature_values_map_delete_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(backing) = require_css_font_feature_values_map_backing(scope, args.this(), "delete")
    else {
        return;
    };
    let Some((name, key)) = css_font_feature_values_map_key(scope, &args, "delete") else {
        return;
    };
    let deleted = backing.delete(scope, key.into()).unwrap_or(false);
    if !deleted {
        rv.set_bool(false);
        return;
    }
    let Some((rule, _, group)) = css_font_feature_values_map_owner(scope, args.this()) else {
        rv.set_bool(true);
        return;
    };
    if apply_live_stylesheet_font_feature_values_rule_map_entry_delete(scope, rule, group, &name) {
        rv.set_bool(true);
        return;
    }
    sync_css_font_feature_values_rule_slots_from_current_rule(scope, rule);
    rv.set_bool(false);
}

pub(crate) fn css_font_feature_values_map_clear_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(backing) = require_css_font_feature_values_map_backing(scope, args.this(), "clear")
    else {
        return;
    };
    backing.clear();
    let Some((rule, _, group)) = css_font_feature_values_map_owner(scope, args.this()) else {
        rv.set_undefined();
        return;
    };
    if apply_css_font_feature_values_rule_map_clear(scope, rule, group) {
        rv.set_undefined();
        return;
    }
    sync_css_font_feature_values_rule_slots_from_current_rule(scope, rule);
    rv.set_undefined();
}

pub(crate) fn css_font_feature_values_map_entries_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_css_font_feature_values_map_iterator(
        scope,
        args.this(),
        "entries",
        MaplikeWebIdlIteratorMethod::Entries,
        &mut rv,
    );
}

pub(crate) fn css_font_feature_values_map_keys_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_css_font_feature_values_map_iterator(
        scope,
        args.this(),
        "keys",
        MaplikeWebIdlIteratorMethod::Keys,
        &mut rv,
    );
}

pub(crate) fn css_font_feature_values_map_values_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    set_css_font_feature_values_map_iterator(
        scope,
        args.this(),
        "values",
        MaplikeWebIdlIteratorMethod::Values,
        &mut rv,
    );
}

fn set_css_font_feature_values_map_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    member: &'static str,
    method: MaplikeWebIdlIteratorMethod,
    rv: &mut v8::ReturnValue<'_, v8::Value>,
) {
    let Some(backing) = require_css_font_feature_values_map_backing(scope, receiver, member) else {
        return;
    };
    if let Some(iterator) = new_maplike_webidl_iterator(scope, backing, method) {
        rv.set(iterator.into());
    } else {
        rv.set_undefined();
    }
}

pub(crate) fn css_font_feature_values_map_for_each_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(backing) = require_css_font_feature_values_map_backing(scope, args.this(), "forEach")
    else {
        return;
    };
    if let Some(result) = call_maplike_webidl_for_each(
        scope,
        backing,
        args.this(),
        args.get(0),
        args.get(1),
        "CSSFontFeatureValuesMap forEach",
    ) {
        rv.set(result);
    }
}

pub(crate) fn find_css_keyframe_rule_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<'s, v8::Object>,
    key: &str,
) -> Option<u32> {
    let index = with_css_rule_native_binding(scope, parent_rule, |binding| {
        binding.find_keyframe_rule_index(key)
    })??;
    u32::try_from(index).ok()
}

pub(crate) fn css_import_rule_href_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSImportRule", "href") {
        return;
    }
    let href = css_import_rule_view_from_object(scope, args.this())
        .map(|view| view.href)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &href));
}

pub(crate) fn css_import_rule_media_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSImportRule", "media") {
        return;
    }
    if let Some(list) = get_private_value(scope, args.this(), CSS_IMPORT_RULE_MEDIA_LIST_SLOT) {
        rv.set(list);
        return;
    }
    let media = css_import_rule_view_from_object(scope, args.this())
        .map(|view| view.media_text)
        .unwrap_or_default();
    let list =
        build_media_list_object(scope, args.this(), &media, CSS_MEDIA_LIST_OWNER_IMPORT_RULE);
    set_private_value(
        scope,
        args.this(),
        CSS_IMPORT_RULE_MEDIA_LIST_SLOT,
        list.into(),
    );
    rv.set(list.into());
}

pub(crate) fn css_import_rule_media_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSImportRule", "media") {
        return;
    }
    let Some(media_text) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSImportRule", "media")
    else {
        return;
    };
    sync_import_rule_media_text(scope, args.this(), &media_text);
}

pub(crate) fn css_import_rule_layer_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSImportRule", "layerName") {
        return;
    }
    let Some(layer_name) =
        css_import_rule_view_from_object(scope, args.this()).and_then(|view| view.layer_name)
    else {
        rv.set(v8::null(scope).into());
        return;
    };
    rv.set(v8_dynamic_string_value(scope, &layer_name));
}

pub(crate) fn css_import_rule_supports_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSImportRule", "supportsText") {
        return;
    }
    let supports_text = css_import_rule_view_from_object(scope, args.this())
        .and_then(|view| view.supports_text)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &supports_text));
}

pub(crate) fn css_font_face_rule_style_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_type_object(
        scope,
        args.this(),
        "CSSFontFaceRule",
        "style",
        CSS_RULE_FONT_FACE_RULE_TYPE,
    ) {
        return;
    }
    let style = css_font_face_rule_style_object(scope, args.this());
    rv.set(style.into());
}

pub(crate) fn css_font_face_rule_style_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    css_descriptor_rule_style_setter_callback(
        scope,
        args,
        rv,
        "CSSFontFaceRule",
        CSS_RULE_FONT_FACE_RULE_TYPE,
    );
}

pub(crate) fn css_page_rule_style_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_type_object(
        scope,
        args.this(),
        "CSSPageRule",
        "style",
        CSS_RULE_PAGE_RULE_TYPE,
    ) {
        return;
    }
    let style = css_page_rule_style_object(scope, args.this());
    rv.set(style.into());
}

pub(crate) fn css_page_rule_style_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    css_descriptor_rule_style_setter_callback(
        scope,
        args,
        rv,
        "CSSPageRule",
        CSS_RULE_PAGE_RULE_TYPE,
    );
}

pub(crate) fn css_margin_rule_style_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_type_object(
        scope,
        args.this(),
        "CSSMarginRule",
        "style",
        CSS_RULE_MARGIN_RULE_TYPE,
    ) {
        return;
    }
    let style = css_margin_rule_style_object(scope, args.this());
    rv.set(style.into());
}

pub(crate) fn css_margin_rule_style_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s, v8::Value>,
) {
    css_descriptor_rule_style_setter_callback(
        scope,
        args,
        rv,
        "CSSMarginRule",
        CSS_RULE_MARGIN_RULE_TYPE,
    );
}

pub(crate) fn css_font_face_rule_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(style) = get_private_object(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT) {
        return style;
    }
    let context = rule
        .get_creation_context(scope)
        .expect("CSSFontFaceRule has a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    let style = build_lightweight_css_font_face_descriptors(scope);
    let style_text = css_font_face_rule_style_text_from_object(scope, rule).unwrap_or_default();
    set_style_object_css_text(scope, style, &style_text);
    if let Some(callback) = v8::Function::builder(css_font_face_rule_style_changed_callback)
        .data(rule.into())
        .build(scope)
    {
        set_lightweight_css_style_change_callback(scope, style, callback);
    }
    set_private_value(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT, style.into());
    style
}

pub(crate) fn css_page_rule_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(style) = get_private_object(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT) {
        return style;
    }
    let context = rule
        .get_creation_context(scope)
        .expect("CSSPageRule has a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    let style = build_lightweight_css_page_descriptors(scope);
    let style_text = css_page_rule_read_from_object(scope, rule)
        .map(|read| read.declaration_text)
        .unwrap_or_default();
    set_style_object_css_text(scope, style, &style_text);
    if let Some(callback) = v8::Function::builder(css_page_rule_style_changed_callback)
        .data(rule.into())
        .build(scope)
    {
        set_lightweight_css_style_change_callback(scope, style, callback);
    }
    set_private_value(scope, rule, CSS_AT_RULE_STYLE_OBJECT_SLOT, style.into());
    style
}

pub(crate) fn css_margin_rule_name_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSMarginRule", "name") {
        return;
    }
    let name = css_page_margin_rule_view_from_object(scope, args.this())
        .map(|view| view.name)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &name));
}

pub(crate) fn css_margin_rule_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(style) = get_private_object(scope, rule, CSS_MARGIN_RULE_STYLE_OBJECT_SLOT) {
        return style;
    }
    let context = rule
        .get_creation_context(scope)
        .expect("CSSMarginRule has a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    let style = build_lightweight_css_style_declaration(scope);
    let style_text = css_page_margin_rule_view_from_object(scope, rule)
        .map(|view| view.style_text)
        .unwrap_or_default();
    set_style_object_css_text(scope, style, &style_text);
    if let Some(callback) = v8::Function::builder(css_margin_rule_style_changed_callback)
        .data(rule.into())
        .build(scope)
    {
        set_lightweight_css_style_change_callback(scope, style, callback);
    }
    set_private_value(scope, rule, CSS_MARGIN_RULE_STYLE_OBJECT_SLOT, style.into());
    style
}

pub(crate) fn css_margin_rule_style_changed_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok(rule) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let style_text = lightweight_css_style_object_css_text(scope, args.this());
    let margin_name = css_page_margin_rule_view_from_object(scope, rule)
        .map(|view| view.name)
        .unwrap_or_default();
    let Some(style_text) = parse_page_margin_descriptor_block_with_stylo(&margin_name, &style_text)
    else {
        sync_css_margin_rule_style_wrapper_from_current_rule(scope, rule, args.this());
        return;
    };
    set_style_object_css_text_without_notify(scope, args.this(), &style_text);
    if apply_css_page_margin_rule_descriptor_block_mutation(scope, rule, &style_text) {
        return;
    }
    sync_css_margin_rule_style_wrapper_from_current_rule(scope, rule, args.this());
}

pub(crate) fn sync_css_margin_rule_style_wrapper_from_current_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    style: v8::Local<'s, v8::Object>,
) {
    if let Some(view) = css_page_margin_rule_view_from_object(scope, rule) {
        set_style_object_css_text_without_notify(scope, style, &view.style_text);
    }
}

pub(crate) fn css_font_face_rule_style_changed_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok(rule) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let style_text = lightweight_css_style_object_css_text(scope, args.this());
    let Some(style_text) = parse_font_face_descriptor_block_with_stylo(&style_text) else {
        sync_css_font_face_rule_style_wrapper_from_current_rule(scope, rule, args.this());
        return;
    };
    if apply_css_font_face_rule_descriptor_block_mutation(scope, rule, &style_text) {
        return;
    }
    sync_css_font_face_rule_style_wrapper_from_current_rule(scope, rule, args.this());
}

pub(crate) fn sync_css_font_face_rule_style_wrapper_from_current_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    style: v8::Local<'s, v8::Object>,
) {
    if let Some(style_text) = css_font_face_rule_style_text_from_object(scope, rule) {
        set_style_object_css_text_without_notify(scope, style, &style_text);
    }
}

pub(crate) fn css_page_rule_style_changed_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Ok(rule) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let style_text = lightweight_css_style_object_css_text(scope, args.this());
    let Some(style_text) = parse_page_descriptor_block_with_stylo(&style_text) else {
        sync_css_page_rule_style_wrapper_from_current_rule(scope, rule, args.this());
        return;
    };
    if apply_css_page_rule_descriptor_block_mutation(scope, rule, &style_text) {
        return;
    }
    sync_css_page_rule_style_wrapper_from_current_rule(scope, rule, args.this());
}

pub(crate) fn sync_css_page_rule_style_wrapper_from_current_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    style: v8::Local<'s, v8::Object>,
) {
    if let Some(read) = css_page_rule_read_from_object(scope, rule) {
        set_style_object_css_text_without_notify(scope, style, &read.declaration_text);
    }
}

pub(crate) fn css_keyframe_rule_key_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let this = css_rule_receiver(scope, &args);
    let key_text = css_rule_native_keyframe_selector_text(scope, this).unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &key_text));
}

pub(crate) fn css_keyframe_rule_key_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(key_text) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSKeyframeRule", "keyText")
    else {
        return;
    };
    let Some(key_text) = normalize_keyframe_selector_text_with_stylo(&key_text) else {
        throw_dom_exception_value(scope, "Invalid keyframe selector.", "SyntaxError");
        return;
    };
    let this = css_rule_receiver(scope, &args);
    apply_css_keyframe_rule_selector_mutation(scope, this, &key_text);
    rv.set_undefined();
}

pub(crate) fn css_keyframe_rule_style_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let this = css_rule_receiver(scope, &args);
    let style = css_keyframe_rule_style_object(scope, this);
    rv.set(style.into());
}

pub(crate) fn css_keyframe_rule_style_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(css_text) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSStyleDeclaration", "cssText")
    else {
        return;
    };
    let this = css_rule_receiver(scope, &args);
    let style = css_keyframe_rule_style_object(scope, this);
    set_style_object_css_text(scope, style, &css_text);
}

pub(crate) fn css_keyframe_rule_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(style) = get_private_object(scope, rule, CSS_KEYFRAME_RULE_STYLE_OBJECT_SLOT) {
        return style;
    }
    let creation_context = rule
        .get_creation_context(scope)
        .expect("CSSKeyframeRule has a creation context");
    if creation_context == scope.get_current_context() {
        return css_keyframe_rule_style_object_in_current_context(scope, rule);
    }
    let style = {
        let target_scope = &mut v8::ContextScope::new(scope, creation_context);
        let style = css_keyframe_rule_style_object_in_current_context(target_scope, rule);
        v8::Global::new(target_scope, style)
    };
    v8::Local::new(scope, &style)
}

fn css_keyframe_rule_style_object_in_current_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let style = build_lightweight_css_keyframe_style_declaration(scope);
    crate::detached_css_style::bind_style_declaration_to_rule(scope, style, rule);
    set_private_value(
        scope,
        rule,
        CSS_KEYFRAME_RULE_STYLE_OBJECT_SLOT,
        style.into(),
    );
    style
}

pub(crate) fn css_namespace_rule_namespace_uri_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSNamespaceRule", "namespaceURI") {
        return;
    }
    let namespace_uri = css_namespace_rule_view_from_object(scope, args.this())
        .map(|view| view.namespace_uri)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &namespace_uri));
}

pub(crate) fn css_namespace_rule_prefix_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSNamespaceRule", "prefix") {
        return;
    }
    let prefix = css_namespace_rule_view_from_object(scope, args.this())
        .map(|view| view.prefix)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &prefix));
}

pub(crate) fn css_style_rule_style_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSStyleRule", "style") {
        return;
    }
    let style = css_style_rule_style_object(scope, args.this());
    rv.set(style.into());
}

pub(crate) fn css_style_rule_style_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSStyleRule", "style") {
        return;
    }
    let Some(css_text) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSStyleDeclaration", "cssText")
    else {
        return;
    };
    let style = css_style_rule_style_object(scope, args.this());
    set_style_object_css_text(scope, style, &css_text);
}

pub(crate) fn css_style_rule_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(style) = get_private_object(scope, rule, CSS_STYLE_RULE_STYLE_OBJECT_SLOT) {
        return style;
    }
    let context = rule
        .get_creation_context(scope)
        .expect("CSSStyleRule has a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    let style = build_lightweight_css_rule_style_declaration(scope);
    crate::detached_css_style::bind_style_declaration_to_rule(scope, style, rule);
    set_private_value(scope, rule, CSS_STYLE_RULE_STYLE_OBJECT_SLOT, style.into());
    style
}

pub(crate) fn css_style_rule_css_rules_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSStyleRule", "cssRules") {
        return;
    }
    rv.set(css_style_rule_rules_array(scope, args.this()).into());
}

pub(crate) fn css_style_rule_rules_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    let context = rule
        .get_creation_context(scope)
        .expect("CSSStyleRule has a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    if let Some(rules) = get_private_value(scope, rule, CSS_STYLE_RULE_NESTED_RULES_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    {
        install_css_rule_list_surface(scope, rules);
        return rules;
    }
    let rules = new_css_rule_list_object(scope);
    initialize_native_css_rule_child_list(scope, rule, rules);
    set_private_value(scope, rule, CSS_STYLE_RULE_NESTED_RULES_SLOT, rules.into());
    rules
}

pub(crate) fn css_nested_declarations_style_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    rv.set(css_nested_declarations_style_object(scope, args.this()).into());
}

pub(crate) fn css_nested_declarations_style_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSNestedDeclarations", "style") {
        return;
    }
    let Some(css_text) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSStyleDeclaration", "cssText")
    else {
        return;
    };
    let style = css_nested_declarations_style_object(scope, args.this());
    set_style_object_css_text(scope, style, &css_text);
}

pub(crate) fn css_nested_declarations_style_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    if let Some(style) = get_private_object(scope, rule, CSS_NESTED_DECLARATIONS_STYLE_OBJECT_SLOT)
    {
        return style;
    }
    let context = rule
        .get_creation_context(scope)
        .expect("CSSNestedDeclarations has a creation context");
    let scope = &mut v8::ContextScope::new(scope, context);
    let style = build_lightweight_css_rule_style_declaration(scope);
    crate::detached_css_style::bind_style_declaration_to_rule(scope, style, rule);
    set_private_value(
        scope,
        rule,
        CSS_NESTED_DECLARATIONS_STYLE_OBJECT_SLOT,
        style.into(),
    );
    style
}
