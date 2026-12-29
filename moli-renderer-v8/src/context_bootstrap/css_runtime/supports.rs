mod condition;
mod properties;

#[cfg(test)]
use condition::css_supports_condition_text;
use condition::css_supports_condition_text_in_document;

use crate::document_runtime::DomHandle;
use crate::native_bridge::{PageScriptHost, element::StyleObservation};

use crate::webidl;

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

pub(in crate::context_bootstrap) fn with_supports_lookup(
    references_name: bool,
    owner: impl FnOnce() -> Option<(*mut PageScriptHost, DomHandle)>,
    evaluate: impl FnOnce(&dyn Fn(&style::values::DashedIdent) -> bool) -> bool,
) -> bool {
    if references_name
        && let Some((host, tree_scope)) = owner()
        && let Some(document) = unsafe { &*host }
            .dom_host()
            .owner_document_handle(tree_scope)
    {
        let mut styles = StyleObservation::new(unsafe { &*host });
        return styles.with_resolution_pass(document, |pass| {
            evaluate(&|name| pass.named_supports_condition(tree_scope, name))
        });
    }
    evaluate(&|_| false)
}
