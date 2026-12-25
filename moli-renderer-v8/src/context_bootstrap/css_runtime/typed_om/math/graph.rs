use super::*;
use std::collections::HashSet;

pub(super) const MAX_WORK: usize = 1_000_000;

/// Charge every edge, including repeated references to a shared child.
/// Reserve the work before expanding a node or allocating pending tasks.
pub(super) struct Budget(usize);

impl Budget {
    pub(super) fn new() -> Self {
        Self(MAX_WORK)
    }

    pub(super) fn spend(&mut self, amount: usize) -> Option<()> {
        self.0 = self.0.checked_sub(amount)?;
        Some(())
    }

    pub(super) fn reserve(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        amount: usize,
    ) -> Option<()> {
        self.spend(amount).or_else(|| {
            crate::util::throw_range_error(scope, "CSS numeric graph is too large");
            None
        })
    }
}

#[derive(Clone)]
pub(super) struct Unit {
    pub value: f64,
    pub unit: String,
}

impl Unit {
    pub fn read<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<Self> {
        Some(Self {
            unit: values::css_unit_value_unit(scope, object)?,
            value: values::css_unit_value_number(scope, object)?,
        })
    }

    pub fn bind<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        realm: v8::Local<'s, v8::Context>,
    ) -> v8::Local<'s, v8::Object> {
        let scope = &mut v8::ContextScope::new(scope, realm);
        values::unit_value(scope, self.value, self.unit)
    }
}

pub(super) enum Node {
    Unit(Unit),
    Math(Kind, Vec<usize>),
}

pub(super) struct Graph {
    pub nodes: Vec<Node>,
    pub roots: Vec<usize>,
}

fn intern<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    identities: v8::Local<'s, v8::Map>,
    objects: &mut Vec<v8::Local<'s, v8::Object>>,
) -> Option<usize> {
    let known = identities.get(scope, object.into())?;
    if !known.is_undefined() {
        return Some(known.uint32_value(scope)? as usize);
    }
    if objects.len() >= MAX_WORK {
        crate::util::throw_range_error(scope, "CSS numeric graph is too large");
        return None;
    }
    let index = objects.len();
    let value = v8::Integer::new_from_unsigned(scope, index as u32);
    identities.set(scope, object.into(), value.into())?;
    objects.push(object);
    Some(index)
}

impl Graph {
    /// Snapshot after all argument conversions. Values are mutable, but child
    /// identities are not. A flat graph avoids native recursion (including Drop)
    /// and visits a shared operand only once, without invoking author getters.
    pub fn read<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        roots: &[v8::Local<'s, v8::Object>],
    ) -> Option<Self> {
        let identities = v8::Map::new(scope);
        let mut objects = Vec::new();
        let roots = roots
            .iter()
            .map(|&object| intern(scope, object, identities, &mut objects))
            .collect::<Option<Vec<_>>>()?;
        let mut nodes = Vec::new();
        let mut budget = Budget::new();
        while nodes.len() < objects.len() {
            let object = objects[nodes.len()];
            if let Some(unit) = Unit::read(scope, object) {
                nodes.push(Node::Unit(unit));
                continue;
            }
            let kind = kind(scope, object)?;
            let children = children(scope, object)?;
            budget.reserve(scope, children.length() as usize)?;
            let children = (0..children.length())
                .map(|i| {
                    let child =
                        v8::Local::<v8::Object>::try_from(children.get_index(scope, i)?).ok()?;
                    intern(scope, child, identities, &mut objects)
                })
                .collect::<Option<Vec<_>>>()?;
            nodes.push(Node::Math(kind, children));
        }
        Some(Self { nodes, roots })
    }
}

/// Compare lazily so an early mismatch does not traverse unrelated subgraphs.
/// Argument conversion has already finished; only private native slots are read.
pub(in crate::context_bootstrap::css_runtime::typed_om) fn equals<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    items: &[v8::Local<'s, v8::Object>],
) -> Option<bool> {
    let identities = v8::Map::new(scope);
    let mut objects = Vec::new();
    let left = intern(scope, receiver, identities, &mut objects)?;
    let mut visited = HashSet::new();
    let mut budget = Budget::new();
    budget.reserve(scope, items.len())?;
    for &item in items {
        let right = intern(scope, item, identities, &mut objects)?;
        let mut pending = vec![(left, right)];
        while let Some((a, b)) = pending.pop() {
            if !visited.insert((a, b)) {
                continue;
            }
            let (a, b) = (objects[a], objects[b]);
            match (Unit::read(scope, a), Unit::read(scope, b)) {
                (Some(a), Some(b)) => {
                    // Even identical objects can hold NaN after arithmetic.
                    if a.unit != b.unit || a.value != b.value {
                        return Some(false);
                    }
                }
                (None, None) => {
                    if kind(scope, a)? != kind(scope, b)? {
                        return Some(false);
                    }
                    let (a, b) = (children(scope, a)?, children(scope, b)?);
                    if a.length() != b.length() {
                        return Some(false);
                    }
                    budget.reserve(scope, a.length() as usize)?;
                    for i in (0..a.length()).rev() {
                        let a = v8::Local::<v8::Object>::try_from(a.get_index(scope, i)?).ok()?;
                        let b = v8::Local::<v8::Object>::try_from(b.get_index(scope, i)?).ok()?;
                        pending.push((
                            intern(scope, a, identities, &mut objects)?,
                            intern(scope, b, identities, &mut objects)?,
                        ));
                    }
                }
                _ => return Some(false),
            }
        }
    }
    Some(true)
}
