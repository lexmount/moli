use super::graph::{bind_unit, read_unit};
use super::*;
use style::typed_om::sum_value::{maximum, minimum};

fn arguments<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<Vec<v8::Local<'s, v8::Object>>> {
    let realm = args.this().get_creation_context(scope)?;
    numberish_arguments(
        scope,
        args,
        args.length() as usize,
        "CSSNumericValue",
        realm,
    )
}

fn unary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    operation: Kind,
    realm: v8::Local<'s, v8::Context>,
) -> Option<v8::Local<'s, v8::Object>> {
    if kind(scope, object) == Some(operation) {
        return operands(scope, object)?.first().copied();
    }
    if let Some(mut value) = read_unit(scope, object) {
        if operation == Kind::Negate {
            value.value = -value.value;
            return Some(bind_unit(scope, realm, value));
        }
        if value.unit == "number" {
            if value.value == 0.0 {
                crate::util::throw_range_error(scope, "Cannot divide by zero");
                return None;
            }
            value.value = 1.0 / value.value;
            return Some(bind_unit(scope, realm, value));
        }
    }
    math_value(scope, operation, &[object], realm)
}

// Fold left to right. A product can have at most one dimensioned factor.
// Keep its unit string, even when the first operand was a scalar.
fn simplify_units<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    operation: Kind,
    items: &[v8::Local<'s, v8::Object>],
) -> Option<Unit> {
    let (&first, rest) = items.split_first()?;
    let mut result = read_unit(scope, first)?;
    for &item in rest {
        let next = read_unit(scope, item)?;
        if operation == Kind::Product {
            if result.unit == "number" {
                result.unit = next.unit;
            } else if next.unit != "number" {
                return None;
            }
            result.value *= next.value;
            continue;
        }
        if result.unit != next.unit {
            return None;
        }
        result.value = match operation {
            Kind::Sum => result.value + next.value,
            Kind::Min => minimum(result.value, next.value),
            Kind::Max => maximum(result.value, next.value),
            _ => unreachable!(),
        };
    }
    Some(result)
}

fn arithmetic<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    operation: Kind,
    transform: Option<Kind>,
) -> Option<v8::Local<'s, v8::Object>> {
    // The binding checks this before conversion. Finish converting *all*
    // arguments before reading mutable operands or testing types/zero divisors.
    let realm = args.this().get_creation_context(scope)?;
    let mut items = arguments(scope, args)?;
    if let Some(transform) = transform {
        for item in &mut items {
            *item = unary(scope, *item, transform, realm)?;
        }
    }
    let mut all = if kind(scope, args.this()) == Some(operation) {
        operands(scope, args.this())?
    } else {
        vec![args.this()]
    };
    all.extend(items);
    if let Some(result) = simplify_units(scope, operation, &all) {
        return Some(bind_unit(scope, realm, result));
    }
    math_value(scope, operation, &all, realm)
}

macro_rules! operation {
    ($callback:ident, $kind:ident, $transform:expr) => {
        pub(super) fn $callback<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue<'_, v8::Value>,
        ) {
            if let Some(value) = arithmetic(scope, &args, Kind::$kind, $transform) {
                rv.set(value.into());
            }
        }
    };
}
operation!(add_callback, Sum, None);
operation!(sub_callback, Sum, Some(Kind::Negate));
operation!(mul_callback, Product, None);
operation!(div_callback, Product, Some(Kind::Invert));
operation!(min_callback, Min, None);
operation!(max_callback, Max, None);

pub(super) fn equals_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(items) = arguments(scope, &args) else {
        return;
    };
    if let Some(equal) = graph::equals(scope, args.this(), &items) {
        rv.set_bool(equal);
    }
}
