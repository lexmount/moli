mod condition;
mod properties;

use condition::css_supports_condition_text;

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
        css_supports_condition_text(&parsed.condition_text)
    } else {
        let Some(parsed) = webidl::parse_args::<CssSupportsPropertyValueArgs>(scope, &args) else {
            return;
        };
        properties::css_supports_property_value(&parsed.property, &parsed.value)
    };
    rv.set(v8::Boolean::new(scope, supported).into());
}
