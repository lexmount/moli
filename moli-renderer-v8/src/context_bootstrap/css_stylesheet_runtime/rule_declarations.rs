use super::*;
use moli_css_parse::{CssDeclarationBlock, CssSetResult};
use style::parser::ParserContext;

pub(crate) fn with_rule_style_declarations<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    read: impl FnOnce(&CssDeclarationBlock) -> R,
) -> Option<R> {
    css_rule_native_declarations(scope, rule).as_ref().map(read)
}

fn rule_declaration_parse_type(rule_type: CssRuleType) -> CssRuleType {
    match rule_type {
        CssRuleType::NestedDeclarations => CssRuleType::Style,
        rule_type => rule_type,
    }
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
        let mut block = css_rule_native_declarations(scope, rule)?;
        let (result, changed) =
            sheet.with_parser_context(rule_declaration_parse_type(rule_type), None, |context| {
                edit(&mut block, context)
            });
        if changed {
            let typed_block = block.has_typed_numeric_values().then(|| block.clone());
            sheet
                .set_declarations(&path, rule_type, block.into_inner())
                .ok()?;
            sync_css_style_sheet_change(scope, sheet_object);
            let _ = with_css_rule_native_binding(scope, rule, |binding| {
                binding.retain_typed_declarations(typed_block);
            });
        }
        return Some(result);
    }
    if let Some(binding) = css_rule_isolated_binding(scope, rule) {
        let mut block = binding.declarations()?;
        let (result, changed) = binding.detached_parser_context(
            rule_declaration_parse_type(rule_type),
            &Default::default(),
            |context| edit(&mut block, context),
        );
        if changed {
            let typed_block = block.has_typed_numeric_values().then(|| block.clone());
            binding
                .native_rule()
                .replace_declarations(binding.shared_lock(), block.into_inner())
                .ok()?;
            binding.retain_typed_declarations(typed_block);
        }
        return Some(result);
    }
    None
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
    set_rule_style_typed_property(scope, rule, name, value, priority, None);
}

pub(crate) fn set_rule_style_typed_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    name: &str,
    value: &str,
    priority: bool,
    typed_values: Option<moli_css_parse::CssDeclaredNumericValues>,
) {
    edit_rule_style_declarations(scope, rule, |block, context| {
        let result = block.set_property_in_context(name, value, priority, context);
        let typed_changed = result != CssSetResult::ParseError
            && typed_values.is_some_and(|values| block.retain_typed_numeric_values(name, values));
        (
            (),
            typed_changed
                || matches!(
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
