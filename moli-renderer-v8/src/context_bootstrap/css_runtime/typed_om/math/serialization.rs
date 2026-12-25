use super::graph::{Budget, Graph, Node, Unit};
use super::*;
use moli_webapi::css_values::{serialize_unit, unit_suffix};

enum Task {
    Value(usize, bool, bool),
    Magnitude(usize),
    Text(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Serialization {
    Numeric,
    Transform,
}

pub(in crate::context_bootstrap::css_runtime::typed_om) fn serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    serialize_expression(scope, object, Serialization::Numeric)
}

pub(in crate::context_bootstrap::css_runtime::typed_om) fn serialize_transform_argument<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<String> {
    serialize_expression(scope, object, Serialization::Transform)
}

/// CSS transform arguments use CSS calculation ordering and canonical units.
/// Normalize only the private graph snapshot. Standalone CSSMathValue strings
/// and the original operands retain their units, order and grouping.
fn normalize_transform(graph: &mut Graph) {
    // Nodes are interned by identity, not in evaluation order. Process shared
    // operands once before folding a parent, even for deep unary chains.
    let mut done = vec![false; graph.nodes.len()];
    let mut work = vec![(graph.roots[0], false)];
    while let Some((index, visited)) = work.pop() {
        if done[index] {
            continue;
        }
        match &mut graph.nodes[index] {
            Node::Unit(unit) => {
                let (name, factor) = conversion::canonical(&unit.unit);
                if name != unit.unit {
                    unit.value *= factor;
                    unit.unit = name.to_owned();
                }
            }
            Node::Math(_, children) if !visited => {
                work.push((index, true));
                work.extend(children.iter().map(|&child| (child, false)));
                continue;
            }
            Node::Math(..) => {
                if let Some(unit) = fold_unit(&graph.nodes, index) {
                    graph.nodes[index] = Node::Unit(unit);
                }
            }
        }
        done[index] = true;
    }
}

fn fold_unit(nodes: &[Node], index: usize) -> Option<Unit> {
    use operations::{maximum, minimum};
    let Node::Math(kind, children) = &nodes[index] else {
        return None;
    };
    let Node::Unit(first) = &nodes[children[0]] else {
        return None;
    };
    let value = match kind {
        Kind::Negate => -first.value,
        Kind::Invert if first.unit == "number" && first.value != 0. => first.value.recip(),
        Kind::Min | Kind::Max | Kind::Clamp
            if matches!(first.unit.as_str(), "px" | "deg" | "number") =>
        {
            let mut values = children.iter().map(|&id| match &nodes[id] {
                Node::Unit(unit) if unit.unit == first.unit => Some(unit.value),
                _ => None,
            });
            if *kind == Kind::Clamp {
                maximum(values.next()??, minimum(values.next()??, values.next()??))
            } else {
                let combine = if *kind == Kind::Min { minimum } else { maximum };
                values.try_fold(first.value, |acc, item| Some(combine(acc, item?)))?
            }
        }
        _ => return None,
    };
    Some(Unit {
        value,
        unit: first.unit.clone(),
    })
}

/// Carry the sign on each edge while flattening. A shared sum can occur
/// both negated and unmodified in the same transform.
fn ordered_terms(
    scope: &mut v8::PinScope<'_, '_>,
    graph: &Graph,
    op: Kind,
    children: &[usize],
    negate: bool,
    budget: &mut Budget,
) -> Option<Vec<(usize, bool)>> {
    let mut flat = Vec::with_capacity(children.len());
    let mut work = children
        .iter()
        .rev()
        .map(|&i| (i, negate))
        .collect::<Vec<_>>();
    while let Some((index, negative)) = work.pop() {
        match &graph.nodes[index] {
            Node::Math(kind, nested) if *kind == op => {
                budget.reserve(scope, nested.len() * 2)?;
                work.extend(nested.iter().rev().map(|&i| (i, negative)));
            }
            Node::Math(Kind::Negate, args) if op == Kind::Sum => {
                budget.reserve(scope, 1)?;
                work.push((args[0], !negative));
            }
            Node::Unit(unit) if op == Kind::Sum => flat.push((index, negative ^ (unit.value < 0.))),
            _ => flat.push((index, negative)),
        }
    }
    // CSS Values 4 sorts numbers first, then percentages, dimensions in
    // ASCII unit order, then other expressions. Equal keys stay in source order.
    flat.sort_by_key(|&(index, _)| match &graph.nodes[index] {
        Node::Unit(unit) => (false, unit_suffix(&unit.unit)),
        Node::Math(..) => (true, ""),
    });
    Some(flat)
}

fn serialize_expression<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    mode: Serialization,
) -> Option<String> {
    let mut graph = Graph::read(scope, &[object])?;
    if mode == Serialization::Transform {
        normalize_transform(&mut graph);
        if let Node::Unit(unit) = &graph.nodes[graph.roots[0]] {
            return Some(format!("calc({})", serialize_unit(unit.value, &unit.unit)));
        }
    }
    let mut tasks = vec![Task::Value(graph.roots[0], false, false)];
    let mut output = String::new();
    let mut budget = Budget::new();
    while let Some(task) = tasks.pop() {
        if output.len() > 16 * 1024 * 1024 {
            crate::util::throw_range_error(scope, "CSS math serialization is too large");
            return None;
        }
        let (index, nested, paren_less) = match task {
            Task::Text(text) => {
                output.push_str(text);
                continue;
            }
            Task::Magnitude(index) => {
                let Node::Unit(unit) = &graph.nodes[index] else {
                    return None;
                };
                output.push_str(&serialize_unit(unit.value.abs(), &unit.unit));
                continue;
            }
            Task::Value(index, nested, paren_less) => (index, nested, paren_less),
        };
        let (op, items) = match &graph.nodes[index] {
            Node::Unit(unit) => {
                output.push_str(&serialize_unit(unit.value, &unit.unit));
                continue;
            }
            Node::Math(op, items) => (*op, items),
        };
        budget.reserve(scope, items.len() * 2)?;
        if matches!(op, Kind::Min | Kind::Max | Kind::Clamp) {
            output.push_str(op.name());
            output.push('(');
            tasks.push(Task::Text(")"));
            for (i, &child) in items.iter().enumerate().rev() {
                tasks.push(Task::Value(child, true, true));
                if i > 0 {
                    tasks.push(Task::Text(", "));
                }
            }
            continue;
        }
        if !paren_less {
            output.push_str(if nested { "(" } else { "calc(" });
            tasks.push(Task::Text(")"));
        }
        if op == Kind::Invert || (op == Kind::Negate && mode == Serialization::Numeric) {
            output.push_str(if op == Kind::Negate { "-" } else { "1 / " });
            tasks.push(Task::Value(items[0], true, false));
            continue;
        }
        if mode == Serialization::Transform {
            let negate = op == Kind::Negate;
            let op = if negate { Kind::Sum } else { op };
            let terms = ordered_terms(scope, &graph, op, items, negate, &mut budget)?;
            for (i, &(child, negative)) in terms.iter().enumerate().rev() {
                if op == Kind::Sum {
                    let unit = matches!(graph.nodes[child], Node::Unit(_));
                    tasks.push(if unit {
                        Task::Magnitude(child)
                    } else {
                        Task::Value(child, true, false)
                    });
                    let prefix = match (i == 0, negative, unit) {
                        (true, true, true) => "-",
                        (true, true, false) => "-1 * ",
                        (true, false, _) => "",
                        (false, true, _) => " - ",
                        (false, false, _) => " + ",
                    };
                    tasks.push(Task::Text(prefix));
                } else {
                    push_operation(&mut tasks, &graph, op, i, child);
                }
            }
        } else {
            for (i, &child) in items.iter().enumerate().rev() {
                push_operation(&mut tasks, &graph, op, i, child);
            }
        }
    }
    Some(output)
}

fn push_operation(tasks: &mut Vec<Task>, graph: &Graph, op: Kind, index: usize, child: usize) {
    let (value, separator) = match (&graph.nodes[child], op) {
        (Node::Math(Kind::Negate, args), Kind::Sum) if index > 0 => (args[0], " - "),
        (Node::Math(Kind::Invert, args), Kind::Product) if index > 0 => (args[0], " / "),
        (_, Kind::Sum) => (child, " + "),
        _ => (child, " * "),
    };
    tasks.push(Task::Value(value, true, false));
    if index > 0 {
        tasks.push(Task::Text(separator));
    }
}
