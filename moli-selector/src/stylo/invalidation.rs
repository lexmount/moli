use dom::ElementState;
use indexmap::IndexMap;
use style::{
    LocalName, Namespace, Prefix,
    dom::{TElement, TNode},
    invalidation::element::restyle_hints::RestyleHint,
    selector_parser::{Snapshot, SnapshotMap},
    servo::attr::{AttrIdentifier, AttrValue},
    values::AtomIdent,
};

use crate::dom::{NodeId, native::DomHost};

use super::style_traversal::StyleDomHostBinding;

#[derive(Debug, Default)]
pub struct StyleMutationSnapshots {
    elements: IndexMap<NodeId, ElementSnapshot>,
}

#[derive(Debug)]
struct ElementSnapshot {
    old_state: ElementState,
    recorded_state: ElementState,
    old_custom_states: Option<Vec<String>>,
    old_attributes: IndexMap<(Option<String>, String), Option<String>>,
}

impl Default for ElementSnapshot {
    fn default() -> Self {
        Self {
            old_state: ElementState::empty(),
            recorded_state: ElementState::empty(),
            old_custom_states: None,
            old_attributes: IndexMap::new(),
        }
    }
}

impl StyleMutationSnapshots {
    pub fn record_attribute(
        &mut self,
        element: NodeId,
        namespace: Option<&str>,
        local_name: &str,
        previous: Option<String>,
    ) {
        self.elements
            .entry(element)
            .or_default()
            .old_attributes
            .entry((namespace.map(str::to_owned), local_name.to_owned()))
            .or_insert(previous);
    }

    pub fn record_state(&mut self, element: NodeId, old_state: ElementState) {
        self.record_state_bits(element, ElementState::all(), old_state);
    }

    pub fn record_state_bits(
        &mut self,
        element: NodeId,
        changed: ElementState,
        old_state: ElementState,
    ) {
        self.elements
            .entry(element)
            .or_default()
            .record_state_bits(changed, old_state);
    }

    pub fn record_custom_states(&mut self, element: NodeId, previous: Vec<String>) {
        self.elements
            .entry(element)
            .or_default()
            .old_custom_states
            .get_or_insert(previous);
    }

    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    pub fn handles(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.elements.keys().copied()
    }

    pub fn merge(&mut self, incoming: Self) {
        for (handle, incoming) in incoming.elements {
            let target = self.elements.entry(handle).or_default();
            target.record_state_bits(incoming.recorded_state, incoming.old_state);
            if target.old_custom_states.is_none() {
                target.old_custom_states = incoming.old_custom_states;
            }
            for (attr, value) in incoming.old_attributes {
                target.old_attributes.entry(attr).or_insert(value);
            }
        }
    }
}

impl StyleDomHostBinding<'_> {
    pub fn computed_element_state(&self, host: &DomHost, handle: NodeId) -> Option<ElementState> {
        Some(self.element(host, handle)?.as_query().computed_state())
    }

    pub fn with_mutation_snapshots(
        &self,
        host: &DomHost,
        input: &StyleMutationSnapshots,
        invalidate: impl FnOnce(&SnapshotMap, &[NodeId]),
    ) -> Vec<(NodeId, RestyleHint)> {
        let mut snapshots = SnapshotMap::new();
        let mut handles = Vec::with_capacity(input.elements.len());
        for (&handle, input) in &input.elements {
            if let Some(element) = self.element(host, handle)
                && let Some(snapshot) =
                    input.to_stylo(host, handle, || element.as_query().computed_state())
            {
                snapshots.insert(element.as_node().opaque(), snapshot);
                handles.push(handle);
            }
        }
        self.collect_native_invalidation_targets(|| {
            self.with_snapshot_handles(handles.iter().copied(), || {
                invalidate(&snapshots, &handles)
            });
        })
    }
}

impl ElementSnapshot {
    fn record_state_bits(&mut self, changed: ElementState, old_state: ElementState) {
        self.old_state |= old_state & (changed - self.recorded_state);
        self.recorded_state |= changed;
    }

    fn to_stylo(
        &self,
        host: &DomHost,
        handle: NodeId,
        current_state: impl FnOnce() -> ElementState,
    ) -> Option<Snapshot> {
        let element = host.node(handle)?.as_element()?;
        let current_state = std::cell::LazyCell::new(current_state);
        let state = if self.recorded_state.is_all() {
            Some(self.old_state)
        } else {
            (!self.recorded_state.is_empty())
                .then(|| (*current_state - self.recorded_state) | self.old_state)
        };
        let mut snapshot = Snapshot {
            state,
            custom_states: self.old_custom_states.as_ref().map(|states| {
                states
                    .iter()
                    .map(|state| AtomIdent::from(state.as_str()))
                    .collect()
            }),
            attrs: None,
            changed_attrs: Default::default(),
            class_changed: false,
            id_changed: false,
            other_attributes_changed: false,
        };
        if self.old_attributes.is_empty() {
            return Some(snapshot);
        }
        let mut attrs = element
            .attributes()
            .iter()
            .map(|attr| {
                let id = AttrIdentifier {
                    local_name: LocalName::from(attr.local_name()),
                    name: LocalName::from(attr.name().as_str()),
                    namespace: Namespace::from(attr.namespace()),
                    prefix: attr.prefix().map(Prefix::from),
                };
                let value = snapshot_attribute_value(&id, attr.value().to_owned());
                (id, value)
            })
            .collect::<Vec<_>>();
        for ((namespace, local_name), previous) in &self.old_attributes {
            let namespace = Namespace::from(namespace.as_deref().unwrap_or_default());
            let local_name = LocalName::from(local_name.as_str());
            let index = attrs
                .iter()
                .position(|(id, _)| id.namespace == namespace && id.local_name == local_name);
            if namespace.0.is_empty() {
                snapshot.class_changed |= &*local_name.0 == "class";
                snapshot.id_changed |= &*local_name.0 == "id";
            }
            snapshot.other_attributes_changed |=
                !namespace.0.is_empty() || !matches!(&*local_name.0, "id" | "class");
            snapshot.changed_attrs.push(local_name.clone());

            match (index, previous) {
                (Some(index), Some(previous)) => {
                    let (id, value) = &mut attrs[index];
                    *value = snapshot_attribute_value(id, previous.clone());
                }
                (Some(index), None) => {
                    attrs.remove(index);
                }
                (None, Some(previous)) => {
                    let id = AttrIdentifier {
                        name: local_name.clone(),
                        local_name,
                        namespace,
                        prefix: None,
                    };
                    let value = snapshot_attribute_value(&id, previous.clone());
                    attrs.push((id, value));
                }
                (None, None) => {}
            }
        }
        if self.old_attributes.keys().any(|(_, name)| name == "href") {
            let href = |namespace: &str| {
                attrs
                    .iter()
                    .find(|(id, _)| &*id.local_name.0 == "href" && &*id.namespace.0 == namespace)
            };
            let was_link = element.hyperlink_href_from(href).is_some()
                || (element.is_html_element("link") && href("").is_some());
            let mut state = snapshot.state.unwrap_or_else(|| *current_state);
            state.remove(ElementState::VISITED_OR_UNVISITED);
            state.set(ElementState::UNVISITED, was_link);
            snapshot.state = Some(state);
        }
        snapshot.attrs = Some(attrs);
        Some(snapshot)
    }
}

fn snapshot_attribute_value(id: &AttrIdentifier, value: String) -> AttrValue {
    if id.namespace.0.is_empty() {
        match &*id.local_name.0 {
            "class" | "part" => return AttrValue::from_serialized_tokenlist(value),
            "id" => return AttrValue::from_atomic(value),
            "exportparts" => return AttrValue::from_shadow_parts(value),
            _ => {}
        }
    }
    AttrValue::from(value)
}

pub fn stylo_shadow_root_host_participates_in_style_scope(host: &DomHost, root: NodeId) -> bool {
    host.shadow_root_host(root)
        .is_some_and(|shadow_host| stylo_shadow_host_participates_in_style_scope(host, shadow_host))
}

fn stylo_shadow_host_participates_in_style_scope(host: &DomHost, shadow_host: NodeId) -> bool {
    // A stylesheet inside a shadow tree can style that tree when the host is in
    // the active document. Detached/child documents are also independent style
    // scopes, even though their nodes are not connected to the active document.
    host.is_connected(shadow_host)
        || host
            .owner_document_handle(shadow_host)
            .is_some_and(|document| document != host.document_handle())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_snapshot_merging_preserves_the_first_value_of_each_bit() {
        let element = NodeId::new(1);
        let mut first = StyleMutationSnapshots::default();
        first.record_state_bits(element, ElementState::FOCUS, ElementState::FOCUS);
        let mut second = StyleMutationSnapshots::default();
        second.record_state_bits(element, ElementState::FOCUS_WITHIN, ElementState::empty());
        second.record_state(element, ElementState::FOCUS_WITHIN | ElementState::DISABLED);
        first.merge(second);

        let snapshot = &first.elements[&element];
        assert_eq!(snapshot.recorded_state, ElementState::all());
        assert_eq!(
            snapshot.old_state,
            ElementState::FOCUS | ElementState::DISABLED
        );
    }
}
