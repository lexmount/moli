mod condition;
mod properties;
mod values;

#[cfg(test)]
pub(crate) use condition::css_supports_condition_text;

use crate::document_runtime::DomHandle;
use crate::native_bridge::{PageScriptHost, element::StyleObservation};

use crate::webidl;
use cssparser::Parser;
use style::{
    context::QuirksMode,
    parser::ParserContext,
    stylesheets::{
        CssRuleType, Origin, UrlExtraData,
        supports_rule::{SupportsCondition, parse_condition_or_declaration},
    },
};
use style_traits::{ParsingMode, ToCss};

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSS.supports")]
struct CssSupportsConditionArgs {
    #[webidl(
        required,
        missing_message = "CSS.supports requires a conditionText or property/value pair"
    )]
    condition_text: String,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSS.supports")]
struct CssSupportsPropertyValueArgs {
    #[webidl(required, missing_message = "CSS.supports requires a property")]
    property: String,
    #[webidl(required, missing_message = "CSS.supports requires a value")]
    value: String,
}

pub(super) fn css_supports_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let supported = if args.length() < 2 {
        let Some(parsed) = webidl::parse_args::<CssSupportsConditionArgs>(scope, &args) else {
            return;
        };
        css_supports_condition_text_in_document(&parsed.condition_text, || {
            let host = super::context_host_ptr_from_global_bridge(scope)?;
            let document = super::registered_properties::css_document_handle(scope, args.this())?;
            Some((host, document))
        })
    } else {
        let Some(parsed) = webidl::parse_args::<CssSupportsPropertyValueArgs>(scope, &args) else {
            return;
        };
        properties::css_supports_property_value(&parsed.property, &parsed.value)
    };
    rv.set(v8::Boolean::new(scope, supported).into());
}

fn stylo_supports_property_value(property: &str, value: &str) -> bool {
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    moli_css_parse::parse_cssom_property_without_document(property, value, false).is_some()
}

pub(crate) fn css_supports_condition_text_in_document(
    condition: &str,
    owner: impl FnOnce() -> Option<(*mut PageScriptHost, DomHandle)>,
) -> bool {
    let text = condition.trim();
    if text.is_empty() {
        return false;
    }
    let mut parser = Parser::new(text);
    if let Ok(condition) = parser.parse_entirely(|input| parse_condition_or_declaration(input)) {
        let supported = with_stylo_supports_context(|context| {
            // Ordinary feature queries need no document or style update.
            if condition.references_name()
                && let Some((host, document)) = owner()
            {
                let mut styles = StyleObservation::new(unsafe { &*host });
                return styles.with_resolution_pass(document, |pass| {
                    eval_stylo_supports_condition(&condition, context, &|name| {
                        pass.named_supports_condition(name)
                    })
                });
            }
            eval_stylo_supports_condition(&condition, context, &|_| false)
        });
        if supported == Some(true) {
            return true;
        }
    }
    condition::css_supports_at_rule_condition(text).unwrap_or(false)
}

fn eval_stylo_supports_condition(
    condition: &SupportsCondition,
    context: &ParserContext,
    lookup: &impl Fn(&style::values::DashedIdent) -> bool,
) -> bool {
    match condition {
        SupportsCondition::Not(condition) => {
            !eval_stylo_supports_condition(condition, context, lookup)
        }
        SupportsCondition::Parenthesized(condition) => {
            eval_stylo_supports_condition(condition, context, lookup)
        }
        SupportsCondition::And(conditions) => conditions
            .iter()
            .all(|condition| eval_stylo_supports_condition(condition, context, lookup)),
        SupportsCondition::Or(conditions) => conditions
            .iter()
            .any(|condition| eval_stylo_supports_condition(condition, context, lookup)),
        SupportsCondition::Declaration(declaration) => declaration.eval(context),
        SupportsCondition::Selector(selector) => selector.eval(context),
        SupportsCondition::AtRule(_) => {
            let css = condition.to_css_string();
            condition::css_supports_at_rule_condition(&css)
                .unwrap_or_else(|| condition.eval(context))
        }
        SupportsCondition::Named(name) => lookup(name),
        SupportsCondition::NamedFeature(_)
        | SupportsCondition::FontFormat(_)
        | SupportsCondition::FontTech(_) => condition.eval(context),
        SupportsCondition::FutureSyntax(css) => {
            condition::css_supports_at_rule_condition(css).unwrap_or(false)
        }
    }
}

fn with_stylo_supports_context<R>(f: impl FnOnce(&ParserContext) -> R) -> Option<R> {
    crate::style_engine::ensure_stylo_browser_compat_prefs();
    let base_url = url::Url::parse("about:blank").ok()?;
    let url_data = UrlExtraData::from(base_url);
    let context = ParserContext::new(
        Origin::Author,
        &url_data,
        Some(CssRuleType::Style),
        ParsingMode::DEFAULT,
        QuirksMode::NoQuirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );
    Some(f(&context))
}
