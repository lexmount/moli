use super::*;
use style::{
    properties::CSSWideKeyword,
    values::computed::font::{FamilyName, FontFamilyNameSyntax},
};

pub(crate) fn normalize_insert_rule_index(index: u32, rules_len: u32) -> Option<u32> {
    (index <= rules_len).then_some(index)
}

pub(crate) fn parse_insert_rule_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rules_len: u32,
) -> Option<CssStyleSheetInsertRuleArgs> {
    let parsed = webidl::parse_args::<CssStyleSheetInsertRuleArgs>(scope, args)?;
    let index = parsed.index;
    let Some(index) = normalize_insert_rule_index(index, rules_len) else {
        webidl::throw_index_size_error(scope);
        return None;
    };
    Some(CssStyleSheetInsertRuleArgs { index, ..parsed })
}

pub(crate) fn parse_grouping_rule_insert_rule_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    rules_len: u32,
) -> Option<CssGroupingRuleInsertRuleArgs> {
    let parsed = webidl::parse_args::<CssGroupingRuleInsertRuleArgs>(scope, args)?;
    let index = parsed.index;
    let Some(index) = normalize_insert_rule_index(index, rules_len) else {
        webidl::throw_index_size_error(scope);
        return None;
    };
    Some(CssGroupingRuleInsertRuleArgs { index, ..parsed })
}

#[cfg(test)]
pub(crate) fn parse_css_rule_list_top_level_snapshots_with_selector_context(
    css_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
) -> Vec<CssRuleSnapshot> {
    let mut selector_context = selector_context.clone();
    parse_top_level_rule_snapshots_with_stylo(css_text, false)
        .into_iter()
        .filter_map(|rule_snapshot| {
            css_style_sheet_rule_text_is_supported_with_selector_context_and_rule_context(
                &rule_snapshot.css_text,
                &selector_context,
                StyleRuleSelectorContext::TopLevel,
            )
            .then(|| {
                selector_context.record_rule_text(&rule_snapshot.css_text);
                rule_snapshot
            })
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn parse_top_level_rule_snapshots_with_stylo(
    css_text: &str,
    constructed: bool,
) -> Vec<CssRuleSnapshot> {
    if constructed {
        parse_constructed_stylesheet_rule_snapshots_with_stylo(css_text)
    } else {
        parse_stylesheet_rule_snapshots_with_stylo(css_text)
    }
}

#[cfg(test)]
pub(crate) fn css_style_sheet_rule_text_is_supported_with_selector_context_and_rule_context(
    rule_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
    style_rule_context: StyleRuleSelectorContext,
) -> bool {
    let trimmed = rule_text.trim_start();
    if let Some(insertable) = css_text_single_stylo_rule_is_insertable(rule_text) {
        return insertable;
    }
    if css_text_starts_with_at_keyword(trimmed, "function") {
        return css_function_rule_text_is_insertable(rule_text);
    }
    trimmed.starts_with('@')
        || parse_valid_style_rule_text_with_selector_context_and_rule_context(
            rule_text,
            selector_context,
            style_rule_context,
        )
        .is_some()
}

pub(crate) fn stylo_parse_relative_rule_type(
    style_rule_context: StyleRuleSelectorContext,
) -> Option<CssRuleType> {
    match style_rule_context {
        StyleRuleSelectorContext::Nested => Some(CssRuleType::Style),
        StyleRuleSelectorContext::Scope => Some(CssRuleType::Scope),
        StyleRuleSelectorContext::TopLevel => None,
    }
}

#[cfg(test)]
pub(crate) fn css_rule_text_is_insertable_with_selector_context_and_rule_context(
    css_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
    style_rule_context: StyleRuleSelectorContext,
) -> bool {
    if let Some(insertable) = css_text_single_stylo_rule_is_insertable(css_text) {
        return insertable;
    }
    parse_valid_style_rule_text_with_selector_context_and_rule_context(
        css_text,
        selector_context,
        style_rule_context,
    )
    .is_some()
        || css_function_rule_text_is_insertable(css_text)
}

#[cfg(test)]
pub(crate) fn css_text_single_stylo_rule_is_insertable(css_text: &str) -> Option<bool> {
    css_text_single_stylo_rule_type(css_text).and_then(css_stylo_rule_type_is_insertable)
}

#[cfg(test)]
pub(crate) fn css_text_starts_with_at_keyword(css_text: &str, keyword: &str) -> bool {
    let Some(after_at) = css_text.strip_prefix('@') else {
        return false;
    };
    let Some((prefix, rest)) = after_at.split_at_checked(keyword.len()) else {
        return false;
    };
    prefix.eq_ignore_ascii_case(keyword)
        && !rest
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn css_style_rule_selector_context_for_parent_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: Option<v8::Local<'s, v8::Object>>,
) -> StyleRuleSelectorContext {
    let mut current = parent_rule;
    while let Some(rule) = current {
        match css_rule_current_stylo_rule_type_from_object(scope, rule) {
            Some(CssRuleType::Style) => return StyleRuleSelectorContext::Nested,
            Some(CssRuleType::Scope) => return StyleRuleSelectorContext::Scope,
            _ => {}
        }
        current = get_private_value(scope, rule, CSS_RULE_PARENT_RULE_SLOT)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    }
    StyleRuleSelectorContext::TopLevel
}

#[cfg(test)]
pub(crate) fn canonical_css_at_rule_text(css_text: &str, kind: CssAtRuleKind) -> String {
    match kind {
        CssAtRuleKind::Namespace => {
            canonical_namespace_rule_text(css_text).unwrap_or_else(|| css_text.trim().to_owned())
        }
        CssAtRuleKind::Import => {
            canonical_import_rule_text(css_text).unwrap_or_else(|| css_text.trim().to_owned())
        }
        CssAtRuleKind::Layer => {
            canonical_layer_rule_text(css_text).unwrap_or_else(|| css_text.trim().to_owned())
        }
        CssAtRuleKind::Media => canonical_grouping_rule_text_with_stylo(css_text, kind)
            .unwrap_or_else(|| css_text.trim().to_owned()),
        CssAtRuleKind::Scope => {
            canonical_scope_rule_text(css_text).unwrap_or_else(|| css_text.trim().to_owned())
        }
        CssAtRuleKind::Page => {
            canonical_page_rule_text(css_text).unwrap_or_else(|| css_text.trim().to_owned())
        }
        CssAtRuleKind::Keyframes => {
            canonical_keyframes_rule_text(css_text).unwrap_or_else(|| css_text.trim().to_owned())
        }
        CssAtRuleKind::Supports => canonical_grouping_rule_text_with_stylo(css_text, kind)
            .unwrap_or_else(|| css_text.trim().to_owned()),
        CssAtRuleKind::Container => {
            canonical_container_rule_text(css_text).unwrap_or_else(|| css_text.trim().to_owned())
        }
        CssAtRuleKind::StartingStyle => canonical_grouping_rule_text_with_stylo(css_text, kind)
            .unwrap_or_else(|| css_text.trim().to_owned()),
        CssAtRuleKind::FontFace => canonical_single_stylesheet_rule_text_with_stylo(
            css_text,
            css_at_rule_stylo_rule_type(kind),
        )
        .unwrap_or_else(|| css_text.trim().to_owned()),
        CssAtRuleKind::Property => canonical_single_stylesheet_rule_text_with_stylo(
            css_text,
            css_at_rule_stylo_rule_type(kind),
        )
        .unwrap_or_else(|| css_text.trim().to_owned()),
        CssAtRuleKind::CounterStyle => canonical_single_stylesheet_rule_text_with_stylo(
            css_text,
            css_at_rule_stylo_rule_type(kind),
        )
        .unwrap_or_else(|| css_text.trim().to_owned()),
        CssAtRuleKind::FontFeatureValues => canonical_single_stylesheet_rule_text_with_stylo(
            css_text,
            css_at_rule_stylo_rule_type(kind),
        )
        .unwrap_or_else(|| css_text.trim().to_owned()),
        _ => css_text.trim().to_owned(),
    }
}

#[cfg(test)]
pub(crate) fn canonical_import_rule_text(css_text: &str) -> Option<String> {
    parse_import_rule_view_with_stylo(css_text).map(|view| view.css_text)
}

#[cfg(test)]
pub(crate) fn canonical_namespace_rule_text(css_text: &str) -> Option<String> {
    parse_namespace_rule_view_with_stylo(css_text).map(|view| view.css_text)
}

#[cfg(test)]
pub(crate) fn canonical_layer_rule_text(css_text: &str) -> Option<String> {
    parse_layer_rule_view_with_stylo(css_text).map(|view| view.css_text)
}

#[cfg(test)]
pub(crate) fn canonical_scope_rule_text(css_text: &str) -> Option<String> {
    parse_condition_rule_view_with_stylo(css_text)
        .filter(|view| view.rule_type == CssRuleType::Scope)
        .map(|view| view.css_text)
}

#[cfg(test)]
pub(crate) fn canonical_container_rule_text(css_text: &str) -> Option<String> {
    parse_condition_rule_view_with_stylo(css_text)
        .filter(|view| view.rule_type == CssRuleType::Container)
        .map(|view| view.css_text)
}

#[cfg(test)]
pub(crate) fn canonical_grouping_rule_text_with_stylo(
    css_text: &str,
    kind: CssAtRuleKind,
) -> Option<String> {
    canonical_single_stylesheet_rule_text_with_stylo(css_text, css_at_rule_stylo_rule_type(kind))
}

#[cfg(test)]
pub(crate) fn canonical_single_stylesheet_rule_text_with_stylo(
    css_text: &str,
    rule_type: CssRuleType,
) -> Option<String> {
    let mut rules = parse_stylesheet_rule_snapshots_with_stylo(css_text).into_iter();
    let rule = rules.next()?;
    if rules.next().is_some() || rule.rule_type != rule_type {
        return None;
    }
    Some(rule.css_text)
}

#[cfg(test)]
pub(crate) fn canonical_page_rule_text(css_text: &str) -> Option<String> {
    css_page_rule_view_from_css_text(css_text).map(|view| view.css_text)
}

#[cfg(test)]
pub(crate) fn canonical_keyframes_rule_text(css_text: &str) -> Option<String> {
    css_keyframes_rule_view_from_css_text(css_text).map(|view| view.css_text)
}

pub(crate) fn css_nested_rule_block_with_selector_context(
    selector_context: &CssomSelectorNamespaceContext,
    block_text: &str,
    rule_type: CssRuleType,
    containing_rule_type_bits: u32,
    style_rule_context: StyleRuleSelectorContext,
    wants_first_declaration_block: bool,
) -> Option<CssDetachedRuleListMutation> {
    let parent_stylesheet_rule_texts = selector_context.stylo_parent_rule_texts();
    parse_nested_rule_block_snapshots_with_stylo(
        &parent_stylesheet_rule_texts,
        block_text,
        rule_type,
        containing_rule_type_bits,
        stylo_parse_relative_rule_type(style_rule_context),
        wants_first_declaration_block,
    )
    .ok()
}

pub(crate) fn font_feature_values_map_values_are_supported(slot: &str, values: &[u32]) -> bool {
    match slot {
        CSS_FONT_FEATURE_VALUES_RULE_ANNOTATION_SLOT
        | CSS_FONT_FEATURE_VALUES_RULE_ORNAMENTS_SLOT
        | CSS_FONT_FEATURE_VALUES_RULE_STYLISTIC_SLOT
        | CSS_FONT_FEATURE_VALUES_RULE_SWASH_SLOT => values.len() == 1,
        CSS_FONT_FEATURE_VALUES_RULE_CHARACTER_VARIANT_SLOT => (1..=2).contains(&values.len()),
        CSS_FONT_FEATURE_VALUES_RULE_STYLESET_SLOT => !values.is_empty(),
        _ => false,
    }
}

pub(crate) fn parse_valid_style_rule_text_with_selector_context(
    rule_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
) -> Option<CssStyleRuleTextParts> {
    parse_valid_style_rule_text_with_selector_context_and_rule_context(
        rule_text,
        selector_context,
        StyleRuleSelectorContext::TopLevel,
    )
}

pub(crate) fn parse_valid_style_rule_text_with_selector_context_and_rule_context(
    rule_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
    rule_context: StyleRuleSelectorContext,
) -> Option<CssStyleRuleTextParts> {
    let rule_snapshot =
        css_text_single_rule_snapshot_with_context(rule_text, selector_context, rule_context)?;
    let parsed = style_rule_text_from_snapshot(&rule_snapshot, selector_context, rule_context)?;
    Some(canonical_style_rule_text(parsed, selector_context))
}

pub(crate) fn parse_valid_keyframe_rule_text(rule_text: &str) -> Option<CssStyleRuleTextParts> {
    let rule_snapshot = css_text_single_keyframe_child_snapshot(rule_text)?;
    let parsed = keyframe_rule_text_from_snapshot(&rule_snapshot)?;
    Some(canonical_declaration_style_rule_text(parsed))
}

pub(crate) fn css_text_single_keyframe_child_snapshot(rule_text: &str) -> Option<CssRuleSnapshot> {
    let keyframes = css_text_single_rule_snapshot(&format!(
        "@keyframes moli_keyframes_parse_context {{ {rule_text} }}"
    ))?;
    if keyframes.rule_type != CssRuleType::Keyframes {
        return None;
    }
    let mut child_rules = keyframes.child_rules.into_iter();
    let rule = child_rules.next()?;
    child_rules.next().is_none().then_some(rule)
}

pub(crate) fn serialize_style_rule_css_text_with_context(
    selector: &str,
    style_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
) -> String {
    let style_text = style_text.trim();
    if let Some(block_text) =
        nested_style_rule_block_text_if_has_rules(style_text, selector_context)
    {
        return serialize_nested_style_rule_css_text_from_block(selector, &block_text);
    }
    if style_text.is_empty() {
        format!("{selector} {{ }}")
    } else {
        format!("{selector} {{ {style_text} }}")
    }
}

pub(crate) fn canonical_style_rule_text(
    parsed: CssStyleRuleTextParts,
    selector_context: &CssomSelectorNamespaceContext,
) -> CssStyleRuleTextParts {
    let selector_text = parsed.selector_text;
    if let Some(style_text) =
        nested_style_rule_block_text_if_has_rules(&parsed.style_text, selector_context)
    {
        let css_text = serialize_nested_style_rule_css_text_from_block(&selector_text, &style_text);
        return CssStyleRuleTextParts {
            css_text,
            selector_text,
            style_text,
        };
    }
    canonical_declaration_style_rule_text(CssStyleRuleTextParts {
        css_text: parsed.css_text,
        selector_text,
        style_text: parsed.style_text,
    })
}

pub(crate) fn nested_style_rule_block_with_selector_context(
    style_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
    style_rule_context: StyleRuleSelectorContext,
) -> Option<CssDetachedRuleListMutation> {
    css_nested_rule_block_with_selector_context(
        selector_context,
        style_text,
        CssRuleType::Style,
        CssRuleType::Style.bit(),
        style_rule_context,
        true,
    )
}

pub(crate) fn canonical_declaration_style_rule_text(
    parsed: CssStyleRuleTextParts,
) -> CssStyleRuleTextParts {
    let style_text = parsed.style_text;
    let css_text = if style_text.is_empty() {
        format!("{} {{ }}", parsed.selector_text)
    } else {
        format!("{} {{ {style_text} }}", parsed.selector_text)
    };
    CssStyleRuleTextParts {
        css_text,
        selector_text: parsed.selector_text,
        style_text,
    }
}

pub(crate) fn css_style_rule_current_selector<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
) -> Option<String> {
    css_rule_native_style_selector_text(scope, rule)
}

pub(crate) fn css_rule_css_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSRule", "cssText") {
        return;
    }
    let css_text = css_rule_serialized_css_text(scope, args.this());
    rv.set(v8_dynamic_string_value(scope, &css_text));
}

pub(crate) fn css_rule_css_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSRule", "cssText") {
        return;
    }
    let Some(css_text) = cssom_dom_string_property_value(scope, args.get(0), "CSSRule", "cssText")
    else {
        return;
    };
    let this = args.this();
    if let Some(binding) = css_rule_isolated_binding(scope, this) {
        let _ = replace_isolated_css_rule_text(scope, this, binding, &css_text);
    } else if css_rule_current_stylo_rule_type_from_object(scope, this)
        == Some(CssRuleType::Keyframe)
    {
        if let Some(parsed) = parse_valid_keyframe_rule_text(&css_text)
            && !(css_keyframe_rule_css_text_reset_can_use_live_stylesheet_declaration_mutation(
                scope, this, &parsed,
            ) && apply_live_stylesheet_rule_declaration_block_mutation(
                scope,
                this,
                CssRuleType::Keyframe,
                &parsed.style_text,
            ))
        {
            apply_live_stylesheet_keyframe_rule_replacement_mutation(scope, this, &parsed.css_text);
        }
    } else if !apply_live_stylesheet_relative_style_rule_replacement_mutation(
        scope, this, &css_text,
    ) {
        let selector_context = css_style_rule_selector_namespace_context(scope, this);
        if let Some(parsed) =
            parse_valid_style_rule_text_with_selector_context(&css_text, &selector_context)
        {
            if !(css_style_rule_css_text_reset_can_use_live_stylesheet_declaration_mutation(
                scope, this, &parsed,
            ) && apply_live_stylesheet_rule_declaration_block_mutation(
                scope,
                this,
                CssRuleType::Style,
                &parsed.style_text,
            )) {
                apply_live_stylesheet_style_rule_replacement_mutation(
                    scope,
                    this,
                    &parsed.css_text,
                );
            }
        } else {
            let css_text = canonical_css_at_rule_reset_text(scope, this, &css_text);
            if css_rule_css_text_reset_matches_current_stylo_rule_type(scope, this, &css_text) {
                apply_live_stylesheet_css_rule_replacement_mutation(scope, this, &css_text);
            }
        }
    }
    rv.set_undefined();
}

pub(crate) fn css_rule_css_text_reset_matches_current_stylo_rule_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    css_text: &str,
) -> bool {
    let Some(expected_rule_type) = css_rule_current_stylo_rule_type_from_object(scope, rule) else {
        return false;
    };
    let Some(reset_rule_type) = css_text_single_stylo_rule_type(css_text) else {
        return false;
    };
    reset_rule_type == expected_rule_type
}

pub(crate) fn css_text_single_rule_snapshot(css_text: &str) -> Option<CssRuleSnapshot> {
    let mut rules = parse_stylesheet_rule_snapshots_with_stylo(css_text).into_iter();
    let rule = rules.next()?;
    rules.next().is_none().then_some(rule)
}

pub(crate) fn css_text_single_rule_snapshot_with_context(
    css_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
    style_rule_context: StyleRuleSelectorContext,
) -> Option<CssRuleSnapshot> {
    if style_rule_context == StyleRuleSelectorContext::TopLevel {
        return css_text_single_stylesheet_rule_snapshot_with_selector_context(
            css_text,
            selector_context,
        );
    }
    let parent_rule_type = match style_rule_context {
        StyleRuleSelectorContext::TopLevel => unreachable!(),
        StyleRuleSelectorContext::Nested => CssRuleType::Style,
        StyleRuleSelectorContext::Scope => CssRuleType::Scope,
    };
    css_text_single_nested_rule_snapshot_with_context(
        css_text,
        selector_context,
        parent_rule_type,
        parent_rule_type.bit(),
        style_rule_context,
    )
}

pub(crate) fn css_text_single_stylesheet_rule_snapshot_with_selector_context(
    css_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
) -> Option<CssRuleSnapshot> {
    let parent_stylesheet_rule_texts = selector_context.stylo_parent_rule_texts();
    parse_stylesheet_rule_snapshot_for_insert_with_stylo(
        &parent_stylesheet_rule_texts,
        css_text,
        parent_stylesheet_rule_texts.len(),
        false,
    )
    .ok()
}

pub(crate) fn css_text_single_nested_rule_snapshot_with_context(
    css_text: &str,
    selector_context: &CssomSelectorNamespaceContext,
    parent_rule_type: CssRuleType,
    containing_rule_type_bits: u32,
    style_rule_context: StyleRuleSelectorContext,
) -> Option<CssRuleSnapshot> {
    let mutation = css_nested_rule_block_with_selector_context(
        selector_context,
        css_text,
        parent_rule_type,
        containing_rule_type_bits,
        style_rule_context,
        false,
    )?;
    let mut rules = mutation.rules.into_iter();
    let rule = rules.next()?;
    rules.next().is_none().then_some(rule)
}

pub(crate) fn css_text_single_stylo_rule_type(css_text: &str) -> Option<CssRuleType> {
    css_text_single_rule_snapshot(css_text).map(|rule| rule.rule_type)
}

pub(crate) fn canonical_css_at_rule_reset_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    css_text: &str,
) -> String {
    if !css_rule_is_at_rule_wrapper(scope, rule) {
        return css_text.trim().to_owned();
    }
    if let Some(rule_snapshot) = css_text_single_rule_snapshot(css_text) {
        return rule_snapshot.css_text;
    }
    css_text.trim().to_owned()
}

pub(crate) struct CssomFontFeatureValuesFamilies {
    serialized: String,
    native: Vec<FamilyName>,
}

impl CssomFontFeatureValuesFamilies {
    pub(crate) fn into_parts(self) -> (String, Vec<FamilyName>) {
        (self.serialized, self.native)
    }
}

fn is_css_name_start_code_point(character: char) -> bool {
    character.is_ascii_alphabetic() || character == '_' || !character.is_ascii()
}

fn is_css_name_code_point(character: char) -> bool {
    is_css_name_start_code_point(character) || character.is_ascii_digit() || character == '-'
}

// Mirrors Blink's IsCSSTokenizerIdentifier(): an identifier without escape
// sequences. CSSFontFeatureValuesRule intentionally classifies each raw,
// comma-separated family string instead of parsing a <family-name>.
fn is_unescaped_css_tokenizer_identifier(value: &str) -> bool {
    let mut characters = value.chars();
    let Some(mut first) = characters.next() else {
        return false;
    };
    if first == '-' {
        let Some(character) = characters.next() else {
            return false;
        };
        first = character;
    }
    is_css_name_start_code_point(first) && characters.all(is_css_name_code_point)
}

fn is_chromium_generic_font_family(value: &str) -> bool {
    // FontFamily::InferredTypeFor performs case-sensitive comparisons.
    matches!(
        value,
        "cursive" | "fantasy" | "monospace" | "sans-serif" | "serif" | "system-ui" | "math"
    )
}

fn cssom_font_feature_values_family_syntax(value: &str) -> FontFamilyNameSyntax {
    // Blink gates `revert-rule` through its runtime feature state here. Use
    // Stylo's enabled CSS-wide keyword set so Moli's enabled feature surface
    // makes the same decision, even when it differs from default Chromium.
    let requires_quotes = CSSWideKeyword::from_ident(value).is_ok()
        || value.eq_ignore_ascii_case("default")
        || is_chromium_generic_font_family(value)
        || !is_unescaped_css_tokenizer_identifier(value);
    if requires_quotes {
        FontFamilyNameSyntax::Quoted
    } else {
        FontFamilyNameSyntax::Identifiers
    }
}

pub(crate) fn normalize_cssom_font_feature_values_families(
    value: &str,
) -> CssomFontFeatureValuesFamilies {
    let mut serialized = String::with_capacity(value.len());
    let mut native = Vec::new();
    for family in value
        .split(',')
        .map(str::trim)
        .filter(|family| !family.is_empty())
    {
        if !native.is_empty() {
            serialized.push_str(", ");
        }
        let syntax = cssom_font_feature_values_family_syntax(family);
        match syntax {
            FontFamilyNameSyntax::Quoted => serialize_string(family, &mut serialized)
                .expect("serializing CSS font family should not fail"),
            FontFamilyNameSyntax::Identifiers => serialized.push_str(family),
        }
        native.push(FamilyName {
            name: style::Atom::from(family),
            syntax,
        });
    }
    CssomFontFeatureValuesFamilies { serialized, native }
}

pub(crate) fn css_page_rule_selector_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSPageRule", "selectorText") {
        return;
    }
    let selector = css_page_rule_read_from_object(scope, args.this())
        .map(|read| read.selector_text)
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &selector));
}

pub(crate) fn css_page_rule_selector_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSPageRule", "selectorText") {
        return;
    }
    let Some(selector) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSPageRule", "selectorText")
    else {
        return;
    };
    let Some(selector) = normalize_page_selector_text_with_stylo(&selector) else {
        return;
    };
    apply_css_page_rule_selector_mutation(scope, args.this(), &selector);
}

#[cfg(test)]
pub(crate) fn serialize_keyframes_name(name: &str) -> String {
    let identifier = serialize_css_identifier(name);
    if keyframes_name_candidate_matches(name, &identifier) {
        return identifier;
    }
    let string = serialize_css_string(name);
    if keyframes_name_candidate_matches(name, &string) {
        return string;
    }
    identifier
}

pub(crate) fn serialize_css_identifier(value: &str) -> String {
    let mut serialized = String::new();
    serialize_identifier(value, &mut serialized)
        .expect("serializing CSS identifier should not fail");
    serialized
}

pub(crate) fn serialize_css_string(value: &str) -> String {
    let mut serialized = String::new();
    serialize_string(value, &mut serialized).expect("serializing CSS string should not fail");
    serialized
}

pub(crate) fn css_style_rule_selector_text_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSStyleRule", "selectorText") {
        return;
    }
    let selector_text = css_style_rule_selector_text_from_live_stylesheet_rule(scope, args.this())
        .unwrap_or_default();
    rv.set(v8_dynamic_string_value(scope, &selector_text));
}

pub(crate) fn css_style_rule_selector_text_setter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !ensure_css_rule_object(scope, args.this(), "CSSStyleRule", "selectorText") {
        return;
    }
    let Some(selector) =
        cssom_dom_string_property_value(scope, args.get(0), "CSSStyleRule", "selectorText")
    else {
        return;
    };
    let parent_rule = get_private_value(scope, args.this(), CSS_RULE_PARENT_RULE_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok());
    let style_rule_context = css_style_rule_selector_context_for_parent_rule(scope, parent_rule);
    let selector_context = css_style_rule_selector_namespace_context(scope, args.this());
    let selector = match canonicalize_cssom_style_rule_selector_text(
        &selector,
        &selector_context.style_rule_namespace_context(),
        style_rule_context,
    ) {
        Ok(selector) => selector,
        Err(_) => {
            rv.set_undefined();
            return;
        }
    };
    apply_css_style_rule_selector_mutation(scope, args.this(), &selector);
    rv.set_undefined();
}

pub(crate) fn set_style_object_css_text_without_notify<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    style: v8::Local<'s, v8::Object>,
    css_text: &str,
) {
    let _ = set_lightweight_css_style_css_text_without_notify(scope, style, css_text);
}
