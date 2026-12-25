use super::*;
use style::typed_om::NumericValue;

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
    if let NumericValue::Unit(unit) = value {
        return Some(values::unit_value(
            scope,
            f64::from(unit.value),
            unit.css_unit_name().to_owned(),
        ));
    }
    let nodes = Node::from_value(value)
        .map_err(|e| conversion::throw(scope, e))
        .ok()?;
    from_expression(scope, &nodes, retain_root_sum)
}

/// Rebuild with fresh private slots in the caller's realm. A shared operand
/// has one identity within a read and is never retained across reads.
pub(in crate::context_bootstrap::css_runtime::typed_om) fn from_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    nodes: &[Node],
    retain_root_sum: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let realm = scope.get_current_context();
    if let [Node::Unit(v)] = nodes {
        return Some(values::unit_value(scope, v.value, v.unit.clone()));
    }
    let order = Node::postorder(nodes)
        .map_err(|e| conversion::throw(scope, e))
        .ok()?;
    let mut objects = vec![None; nodes.len()];
    for index in order {
        let object = match &nodes[index] {
            Node::Unit(v) => values::unit_value(scope, v.value, v.unit.clone()),
            Node::Math(Kind::Sum, children)
                if children.len() == 1 && !(index == 0 && retain_root_sum) =>
            {
                objects[children[0]]?
            }
            Node::Math(kind, children) => {
                let args = children
                    .iter()
                    .map(|&id| objects[id])
                    .collect::<Option<Vec<_>>>()?;
                math_value(scope, *kind, &args, realm)?
            }
        };
        objects[index] = Some(object);
    }
    objects[0]
}
