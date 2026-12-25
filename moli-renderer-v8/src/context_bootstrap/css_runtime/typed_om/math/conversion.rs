use super::*;
use style::typed_om::{expression::ConversionError as Error, sum_value::SumValue};

pub(super) fn throw(scope: &mut v8::PinScope<'_, '_>, error: Error) {
    match error {
        Error::Incompatible => throw_type_error(
            scope,
            "CSS numeric value cannot be converted to these units",
        ),
        Error::TooLarge => {
            crate::util::throw_range_error(scope, "CSS numeric conversion is too large")
        }
    }
}

/// Convert internal numeric state without invoking an overridable JS method.
pub(in crate::context_bootstrap::css_runtime::typed_om) fn to_unit_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    unit: &str,
) -> Option<f64> {
    let nodes = graph::read(scope, object)?;
    SumValue::from_nodes(&nodes)
        .and_then(|sum| sum.to_double(unit))
        .map_err(|e| throw(scope, e))
        .ok()
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "CSSNumericValue.to")]
struct ToArgs {
    #[webidl(required, converter = "usv_string")]
    unit: String,
}

fn normalize(scope: &mut v8::PinScope<'_, '_>, name: &str) -> Option<String> {
    values::normalize_unit_name(name).or_else(|| {
        webidl::throw_dom_exception(scope, "SyntaxError", "Invalid CSS numeric unit");
        None
    })
}

pub(super) fn to_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<ToArgs>(scope, &args) else {
        return;
    };
    if let Some(unit) = normalize(scope, &parsed.unit)
        && let Some(realm) = args.this().get_creation_context(scope)
        && let Some(value) = to_unit_number(scope, args.this(), &unit)
    {
        rv.set(graph::bind_unit(scope, realm, Unit { value, unit }).into());
    }
}

pub(super) fn to_sum_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let mut names = Vec::new();
    for index in 0..args.length() {
        match webidl::convert::<webidl::UsvString>(
            scope,
            args.get(index),
            webidl::Context::argument("CSSNumericValue.toSum", index as usize + 1),
        ) {
            Ok(unit) => names.push(unit.0),
            Err(error) => {
                webidl::throw_error(scope, &error);
                return;
            }
        }
    }
    // Normalize only after all Web IDL conversions (which may invoke script).
    let Some(names) = names
        .iter()
        .map(|s| normalize(scope, s))
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    let Some(realm) = args.this().get_creation_context(scope) else {
        return;
    };
    let Some(nodes) = graph::read(scope, args.this()) else {
        return;
    };
    let units = names.iter().map(String::as_str).collect::<Vec<_>>();
    let result = SumValue::from_nodes(&nodes).and_then(|sum| sum.to_doubles(&units));
    let values = match result {
        Ok(values) => values,
        Err(e) => return throw(scope, e),
    };
    let items = values
        .into_iter()
        .map(|v| graph::bind_unit(scope, realm, v))
        .collect::<Vec<_>>();
    if let Some(value) = math_value(scope, Kind::Sum, &items, realm) {
        rv.set(value.into());
    }
}
