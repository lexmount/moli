use super::*;
use moli_css_parse::{CssDeclarationBlock, CssSetResult};
use style::parser::ParserContext;
use style::shared_lock::{SharedRwLockReadGuard, ToCssWithGuard};
use style::stylesheets::FunctionDeclarations;

pub(crate) fn with_rule_style_declarations<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    read: impl FnOnce(&CssDeclarationBlock) -> R,
) -> Option<R> {
    css_rule_native_declarations(scope, rule).as_ref().map(read)
}

use style::font_face::{DescriptorId, FontFaceRule};
use style_traits::CssStringWriter;

// Reads borrow the native rule for the duration of the projection. Edits
// take a private copy and publish it through the same stylesheet transaction.
pub(crate) enum RuleDeclarations<F, D> {
    Properties(CssDeclarationBlock),
    FontFace(F),
    Function(D),
}

type DeclarationView<'a> =
    RuleDeclarations<&'a FontFaceRule, (&'a FunctionDeclarations, &'a SharedRwLockReadGuard<'a>)>;
type EditableDeclarations = RuleDeclarations<Box<FontFaceRule>, Box<FunctionDeclarations>>;

fn descriptor_value(face: &FontFaceRule, name: &str) -> Option<String> {
    let id = DescriptorId::from_ident(name).ok()?;
    let mut css = CssStringWriter::new();
    face.descriptors.get(id, &mut css).ok()?;
    Some(css.trim().to_owned())
}

impl DeclarationView<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Properties(block) => block.len(),
            Self::Function((declarations, _)) => declarations.descriptors.len(),
            Self::FontFace(face) => face.descriptors.len(),
        }
    }

    pub(crate) fn item(&self, index: usize) -> Option<String> {
        match self {
            Self::Properties(block) => block.item(index),
            Self::Function((declarations, _)) => {
                Some(declarations.descriptors.get(index)?.0.name())
            }
            Self::FontFace(face) => Some(face.descriptors.at(index)?.cssom_name().to_owned()),
        }
    }

    pub(crate) fn css_text(&self) -> String {
        match self {
            Self::Properties(block) => block.css_text(),
            Self::Function((declarations, guard)) => declarations.to_css_string(guard),
            Self::FontFace(face) => face.style_css_text(),
        }
    }

    pub(crate) fn property_value(&self, name: &str) -> Option<String> {
        match self {
            Self::Properties(block) => block.property_value(name),
            Self::Function((declarations, _)) => {
                declarations.descriptor_value(name).map(str::to_owned)
            }
            Self::FontFace(face) => descriptor_value(face, name),
        }
    }

    pub(crate) fn property_priority(&self, name: &str) -> bool {
        match self {
            Self::Properties(block) => block.property_priority(name),
            Self::Function(_) => false,
            Self::FontFace(face) => {
                DescriptorId::from_ident(name).is_ok_and(|id| face.descriptor_is_important(id))
            }
        }
    }
}

pub(crate) fn with_cssom_declarations<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    read: impl FnOnce(DeclarationView<'_>) -> R,
) -> Option<R> {
    with_css_rule_native_binding(scope, rule, |binding| {
        if binding.rule_type() == CssRuleType::FontFace {
            return binding.with_font_face(|face| read(RuleDeclarations::FontFace(face)));
        }
        if let crate::live_stylesheet::NativeStylesheetRule::Css(
            style::stylesheets::CssRule::FunctionDeclarations(block),
        ) = binding.native_rule()
        {
            let guard = binding.shared_lock().read();
            return Some(read(RuleDeclarations::Function((
                block.read_with(&guard),
                &guard,
            ))));
        }
        Some(read(RuleDeclarations::Properties(binding.declarations()?)))
    })?
}

fn rule_declaration_parse_type(rule_type: CssRuleType) -> CssRuleType {
    match rule_type {
        // CSSMarginRule.style exposes regular properties, including box margins.
        CssRuleType::NestedDeclarations | CssRuleType::Margin => CssRuleType::Style,
        CssRuleType::FunctionDeclarations => CssRuleType::Function,
        rule_type => rule_type,
    }
}

fn edit_rule_style_declarations<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    edit: impl FnOnce(&mut EditableDeclarations, &mut ParserContext<'_>) -> (R, bool),
) -> Option<R> {
    let binding = css_rule_native_binding(scope, rule)?;
    let rule_type = binding.rule_type();
    let mut block = if rule_type == CssRuleType::FontFace {
        RuleDeclarations::FontFace(binding.with_font_face(|face| Box::new(face.clone()))?)
    } else if rule_type == CssRuleType::FunctionDeclarations {
        RuleDeclarations::Function(Box::new(binding.function_declarations()?))
    } else {
        RuleDeclarations::Properties(binding.declarations()?)
    };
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
        let (result, changed) =
            sheet.with_parser_context(rule_declaration_parse_type(rule_type), None, |context| {
                edit(&mut block, context)
            });
        if changed {
            match block {
                RuleDeclarations::Properties(block) => {
                    sheet.set_declarations(&path, rule_type, block.into_inner())
                }
                RuleDeclarations::Function(declarations) => {
                    sheet.set_function_declarations(&path, *declarations)
                }
                RuleDeclarations::FontFace(face) => {
                    sheet.set_font_face_rule_descriptors(&path, *face)
                }
            }
            .ok()?;
            sync_css_style_sheet_change(scope, sheet_object);
        }
        return Some(result);
    }
    if binding.is_isolated() {
        let (result, changed) = binding.detached_parser_context(
            rule_declaration_parse_type(rule_type),
            &Default::default(),
            |context| edit(&mut block, context),
        );
        if changed {
            match block {
                RuleDeclarations::Properties(block) => binding
                    .native_rule()
                    .replace_declarations(binding.shared_lock(), block.into_inner()),
                RuleDeclarations::Function(declarations) => binding
                    .native_rule()
                    .replace_function_declarations(binding.shared_lock(), *declarations),
                RuleDeclarations::FontFace(face) => binding
                    .native_rule()
                    .replace_font_face_descriptors(binding.shared_lock(), *face),
            }
            .ok()?;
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
        let block = match block {
            RuleDeclarations::Properties(block) => block,
            RuleDeclarations::Function(declarations) => {
                **declarations = FunctionDeclarations::parse_descriptors(
                    context,
                    &declarations.return_type,
                    &mut style::values::Parser::new(text),
                );
                return ((), true);
            }
            RuleDeclarations::FontFace(face) => {
                let replacement = style::moli_rule_tree::parse_font_face_cssom_style(context, text);
                let changed = face.descriptors != replacement.descriptors
                    || face.descriptor_importance != replacement.descriptor_importance;
                **face = replacement;
                return ((), changed);
            }
        };
        let replacement = CssDeclarationBlock::parse_css_text(text, context);
        let changed = *block != replacement;
        *block = replacement;
        ((), changed)
    });
}

pub(crate) fn set_rule_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    input: crate::css_style::CssPropertyInput<'_>,
) {
    let valid = edit_rule_style_declarations(scope, rule, |block, context| {
        let block = match block {
            RuleDeclarations::Properties(block) => block,
            RuleDeclarations::Function(declarations) => {
                let crate::css_style::CssPropertyInput::Cssom {
                    property: crate::css_style::CssomProperty::Name(name),
                    value,
                    priority,
                } = input
                else {
                    return (false, false);
                };
                if value.is_empty() {
                    return (true, declarations.remove_descriptor(name).is_some());
                }
                if priority {
                    return (false, false);
                }
                let valid = declarations
                    .set_descriptor(context, name, &mut style::values::Parser::new(value))
                    .is_ok();
                return (valid, valid);
            }
            RuleDeclarations::FontFace(face) => {
                let crate::css_style::CssPropertyInput::Cssom {
                    property: crate::css_style::CssomProperty::Name(name),
                    value,
                    priority,
                } = input
                else {
                    return (false, false);
                };
                let Ok(id) = DescriptorId::from_ident(name) else {
                    return (false, false);
                };
                if value.is_empty() {
                    return (true, face.remove_descriptor(id));
                }
                let Ok(changed) =
                    face.descriptors
                        .set(id, context, &mut cssparser::Parser::new(value))
                else {
                    return (false, false);
                };
                let priority_changed = face.set_descriptor_importance(id, priority);
                return (true, changed || priority_changed);
            }
        };
        let Some(parsed) = input.parse(context, Some(block)) else {
            return (false, false);
        };
        let result = block.set_parsed_property(parsed);
        let changed = matches!(
            result,
            CssSetResult::ChangedPropertySet | CssSetResult::ModifiedExisting
        );
        (true, changed)
    });
    if valid == Some(false) {
        input.reject(scope);
    }
}

pub(crate) fn remove_rule_style_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rule: v8::Local<'s, v8::Object>,
    name: &str,
) -> String {
    edit_rule_style_declarations(scope, rule, |block, _| {
        let block = match block {
            RuleDeclarations::Properties(block) => block,
            RuleDeclarations::Function(declarations) => {
                let Some(removed) = declarations.remove_descriptor(name) else {
                    return (String::new(), false);
                };
                return (removed.css_text().to_owned(), true);
            }
            RuleDeclarations::FontFace(face) => {
                let Ok(id) = DescriptorId::from_ident(name) else {
                    return (String::new(), false);
                };
                let old = descriptor_value(face, name).unwrap_or_default();
                return (old, face.remove_descriptor(id));
            }
        };
        let removed = block.remove_property(name);
        (removed.old_value.unwrap_or_default(), removed.changed)
    })
    .unwrap_or_default()
}
