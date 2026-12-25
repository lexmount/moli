use super::*;
use style::typed_om::{MathValue, NumericValue};

enum Work<'a> {
    Value(&'a NumericValue),
    Bind(Kind, usize),
}

/// Project the style engine's computed calculation tree directly into native
/// Typed OM objects. An explicit stack bounds work and avoids recursive V8
/// allocation; no public constructors or serialized CSS participate.
pub(in crate::context_bootstrap::css_runtime::typed_om) fn from_native<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &NumericValue,
) -> Option<v8::Local<'s, v8::Object>> {
    bind(scope, value, false)
}

/// CSSNumericValue.parse retains a root calc() even if it simplifies to one
/// numeric leaf. Property values use the simplified leaf directly.
pub(in crate::context_bootstrap::css_runtime::typed_om) fn from_calculation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &NumericValue,
) -> Option<v8::Local<'s, v8::Object>> {
    bind(scope, value, true)
}

fn bind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: &NumericValue,
    retain_root_sum: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let realm = scope.get_current_context();
    let mut work = vec![Work::Value(value)];
    let mut objects = Vec::new();
    let mut budget = graph::Budget::new();
    while let Some(next) = work.pop() {
        match next {
            Work::Value(NumericValue::Unit(unit)) => {
                let name = values::native_unit_name(unit.unit.clone());
                objects.push(values::unit_value(scope, f64::from(unit.value), name));
            }
            Work::Value(NumericValue::Math(value)) => {
                let (kind, children): (_, &[NumericValue]) = match value {
                    MathValue::Sum(sum) => (Kind::Sum, &sum.values),
                    MathValue::Product(children) => (Kind::Product, &children.values),
                    MathValue::Min(children) => (Kind::Min, &children.values),
                    MathValue::Max(children) => (Kind::Max, &children.values),
                    MathValue::Clamp(children) => (Kind::Clamp, &children.values[..]),
                    MathValue::Negate(child) => {
                        (Kind::Negate, std::slice::from_ref(child.value.as_ref()))
                    }
                    MathValue::Invert(child) => {
                        (Kind::Invert, std::slice::from_ref(child.value.as_ref()))
                    }
                };
                budget.reserve(scope, children.len())?;
                // The style engine wraps a scalar calculation in a unary sum.
                // At computed-value time it is the scalar CSSUnitValue.
                if kind == Kind::Sum && children.len() == 1 && !(retain_root_sum && work.is_empty())
                {
                    work.push(Work::Value(&children[0]));
                    continue;
                }
                work.push(Work::Bind(kind, children.len()));
                work.extend(children.iter().rev().map(Work::Value));
            }
            Work::Bind(kind, count) => {
                let start = objects.len().checked_sub(count)?;
                let object = math_value(scope, kind, &objects[start..], realm)?;
                objects.truncate(start);
                objects.push(object);
            }
        }
    }
    objects.pop()
}
