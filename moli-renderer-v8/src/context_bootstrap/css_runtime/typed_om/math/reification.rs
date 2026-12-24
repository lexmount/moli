use super::*;
use style::typed_om::NumericValue;

impl<'s> values::StyleValueFactory<'s> {
    /// CSSNumericValue.parse preserves a root calc() even when a property
    /// would use the simplified leaf directly.
    pub(in crate::context_bootstrap::css_runtime::typed_om) fn numeric(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        value: NumericValue,
        retain_root_sum: bool,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if let NumericValue::Unit(unit) = value {
            return self.borrowed_unit(scope, f64::from(unit.value), unit.css_unit_name());
        }
        let nodes = Node::from_value(&value)
            .map_err(|e| conversion::throw(scope, e))
            .ok()?;
        self.expression(scope, &nodes, retain_root_sum)
    }

    /// Visit shared operands once per graph. Only immutable unit names and
    /// binding handles can be reused between distinct nodes or expressions.
    pub(in crate::context_bootstrap::css_runtime::typed_om) fn expression(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        nodes: &[Node],
        retain_root_sum: bool,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.expression_with_units(scope, nodes, retain_root_sum, |v| (v.value, &v.unit))
    }

    /// Project units while binding each operand so the shared expression stays immutable.
    pub(in crate::context_bootstrap::css_runtime::typed_om) fn expression_with_units(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        nodes: &[Node],
        retain_root_sum: bool,
        project: impl Fn(&Unit) -> (f64, &str),
    ) -> Option<v8::Local<'s, v8::Object>> {
        let mut bind = |scope: &mut v8::PinScope<'s, '_>, v: &Unit| {
            let (value, unit) = project(v);
            self.borrowed_unit(scope, value, unit)
        };
        if let [Node::Unit(v)] = nodes {
            return bind(scope, v);
        }
        let order = Node::postorder(nodes)
            .map_err(|e| conversion::throw(scope, e))
            .ok()?;
        let realm = scope.get_current_context();
        let mut objects = vec![None; nodes.len()];
        for index in order {
            let object = match &nodes[index] {
                Node::Unit(v) => bind(scope, v)?,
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

    /// Wrap the source directly so exposing a color channel never copies
    /// its expression tree just to append a conversion factor.
    pub(in crate::context_bootstrap::css_runtime::typed_om) fn scaled_percentage(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        nodes: &[Node],
        scale: f64,
        divide: bool,
    ) -> Option<v8::Local<'s, v8::Object>> {
        // The channel snapshot can unwrap this projection on write-back.
        // Keep even calc(<number>) distinct from a literal in that source.
        let source = self.expression(scope, nodes, true)?;
        let mut factor = self.unit(scope, scale, "percent")?;
        let realm = scope.get_current_context();
        if divide {
            factor = math_value(scope, Kind::Invert, &[factor], realm)?;
        }
        math_value(scope, Kind::Product, &[source, factor], realm)
    }
}
