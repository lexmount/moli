use super::*;
use moli_css_parse::{CssDeclarationBlock, CssSetResult};
use style::{
    context::QuirksMode, moli_declaration_block::style_context, parser::ParserContext,
    stylesheets::UrlExtraData,
};

const RULE_DECLARATION_BASE_URL: &str = "__moliRuleDeclarationBaseUrl";
const RULE_DECLARATION_QUIRKS_MODE: &str = "__moliRuleDeclarationQuirksMode";

pub(crate) fn with_rule_style_declarations<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    read: impl FnOnce(&CssDeclarationBlock) -> R,
) -> Option<R> {
    if let Some(block) = css_rule_attached_native_declarations(scope, rule) {
        return Some(read(&block));
    }
    let id = css_rule_stylo_declaration_block_id(scope, rule)?;
    crate::detached_css_style::with_stored_rule_declarations(id, read)
}

fn rule_declaration_parse_type(rule_type: CssRuleType) -> CssRuleType {
    match rule_type {
        CssRuleType::NestedDeclarations => CssRuleType::Style,
        rule_type => rule_type,
    }
}

pub(super) fn with_rule_declaration_context<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    rule_type: CssRuleType,
    run: impl FnOnce(&ParserContext<'_>) -> R,
) -> R {
    let rule_type = rule_declaration_parse_type(rule_type);
    if css_rule_has_attached_native_binding(scope, rule)
        && let Some(sheet) = get_private_object(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT)
            .and_then(|sheet| css_style_sheet_live_stylesheet(scope, sheet))
    {
        return sheet.with_parser_context(rule_type, None, |context| run(context));
    }
    let url = url::Url::parse(&private_string(scope, rule, RULE_DECLARATION_BASE_URL))
        .unwrap_or_else(|_| url::Url::parse("about:blank").unwrap());
    let url_data = UrlExtraData::from(url);
    let quirks_mode = match private_u32(scope, rule, RULE_DECLARATION_QUIRKS_MODE) {
        Some(1) => QuirksMode::LimitedQuirks,
        Some(2) => QuirksMode::Quirks,
        _ => QuirksMode::NoQuirks,
    };
    let mut context = style_context(&url_data, quirks_mode);
    context.nesting_context = style::parser::NestingContext::new(rule_type.into(), None);
    run(&context)
}

fn edit_rule_style_declarations<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    edit: impl FnOnce(&mut CssDeclarationBlock, &ParserContext<'_>) -> (R, bool),
) -> Option<R> {
    let rule_type = css_rule_current_stylo_rule_type_from_object(scope, rule)?;
    let entry = get_private_object(scope, rule, CSS_RULE_PARENT_STYLE_SHEET_SLOT).and_then(
        |sheet_object| {
            Some((
                sheet_object,
                css_style_sheet_live_stylesheet(scope, sheet_object)?,
                css_rule_attached_native_path(scope, rule, sheet_object)?,
            ))
        },
    );
    if let Some((sheet_object, sheet, path)) = entry {
        let mut block = css_rule_attached_native_declarations(scope, rule)?;
        let (result, changed) =
            sheet.with_parser_context(rule_declaration_parse_type(rule_type), None, |context| {
                edit(&mut block, context)
            });
        if changed {
            sheet
                .set_declarations(&path, rule_type, block.into_inner())
                .ok()?;
            sync_css_style_sheet_change(scope, sheet_object);
        }
        return Some(result);
    }
    let id = css_rule_stylo_declaration_block_id(scope, rule)?;
    with_rule_declaration_context(scope, rule, rule_type, |context| {
        crate::detached_css_style::edit_stored_rule_declarations(id, |block| edit(block, context).0)
    })
}

pub(crate) fn replace_rule_style_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    text: &str,
) {
    edit_rule_style_declarations(scope, rule, |block, context| {
        let replacement = CssDeclarationBlock::parse_css_text(text, context);
        let changed = *block != replacement;
        *block = replacement;
        ((), changed)
    });
}

pub(crate) fn set_rule_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    name: &str,
    value: &str,
    priority: bool,
) {
    edit_rule_style_declarations(scope, rule, |block, context| {
        let result = block.set_property_in_context(name, value, priority, context);
        (
            (),
            matches!(
                result,
                CssSetResult::ChangedPropertySet | CssSetResult::ModifiedExisting
            ),
        )
    });
}

pub(crate) fn remove_rule_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    name: &str,
) -> String {
    edit_rule_style_declarations(scope, rule, |block, _| {
        let removed = block.remove_property(name);
        (removed.old_value.unwrap_or_default(), removed.changed)
    })
    .unwrap_or_default()
}

pub(super) fn record_rule_declaration_base<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    sheet: &crate::live_stylesheet::LiveStylesheetRef,
) {
    let base_url = v8_dynamic_string_value(scope, sheet.base_url().as_str());
    set_private_value(scope, rule, RULE_DECLARATION_BASE_URL, base_url);
    let mode = sheet.with_parser_context(CssRuleType::Style, None, |context| {
        match context.quirks_mode {
            QuirksMode::NoQuirks => 0,
            QuirksMode::LimitedQuirks => 1,
            QuirksMode::Quirks => 2,
        }
    });
    set_private_u32(scope, rule, RULE_DECLARATION_QUIRKS_MODE, mode);
}

pub(super) fn inherit_rule_declaration_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    parent: v8::Local<'s, v8::Object>,
) {
    for key in [RULE_DECLARATION_BASE_URL, RULE_DECLARATION_QUIRKS_MODE] {
        if let Some(value) = get_private_value(scope, parent, key) {
            set_private_value(scope, rule, key, value);
        }
    }
}
