use std::sync::Arc;

use super::super::super::focus::DomFocusStateChange;
use super::{DomHandle, DomMutationEffects};
use thin_vec::ThinVec;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomStyleInvalidationInputs {
    pub(super) attribute_mutations: Vec<DomAttributeMutation>,
    pub(super) child_list_mutations: Vec<DomChildListMutation>,
    pub(super) character_data_mutations: Vec<DomHandle>,
    focus_state_changes: ThinVec<DomFocusStateChange>,
}

impl DomStyleInvalidationInputs {
    pub fn attribute_mutations(&self) -> &[DomAttributeMutation] {
        &self.attribute_mutations
    }

    pub fn child_list_mutations(&self) -> &[DomChildListMutation] {
        &self.child_list_mutations
    }

    pub fn character_data_mutations(&self) -> &[DomHandle] {
        &self.character_data_mutations
    }

    pub fn focus_state_changes(&self) -> &[DomFocusStateChange] {
        &self.focus_state_changes
    }

    fn mark_character_data_mutation(&mut self, target: DomHandle) {
        if !self.character_data_mutations.contains(&target) {
            self.character_data_mutations.push(target);
        }
    }

    pub(super) fn push_attribute_mutation(&mut self, mutation: DomAttributeMutation) {
        if !self.attribute_mutations.contains(&mutation) {
            self.attribute_mutations.push(mutation);
        }
    }

    fn push_child_list_mutation(&mut self, mutation: DomChildListMutation) {
        if !self.child_list_mutations.contains(&mutation) {
            self.child_list_mutations.push(mutation);
        }
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.focus_state_changes.extend(other.focus_state_changes);
        for mutation in other.attribute_mutations {
            self.push_attribute_mutation(mutation);
        }
        for target in other.character_data_mutations {
            self.mark_character_data_mutation(target);
        }
        for mutation in other.child_list_mutations {
            self.push_child_list_mutation(mutation);
        }
    }
}

impl DomMutationEffects {
    pub(in crate::native::host) fn extend_focus_state_changes(
        &mut self,
        changes: Vec<DomFocusStateChange>,
    ) {
        self.changed |= !changes.is_empty();
        self.style.focus_state_changes.extend(changes);
    }

    /// Publish these effects before a synchronous debugger pause.
    pub fn take_focus_state_changes(&mut self) -> ThinVec<DomFocusStateChange> {
        std::mem::take(&mut self.style.focus_state_changes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomAttributeMutation {
    pub(super) target: DomHandle,
    pub(super) local_name: Arc<str>,
    pub(super) namespace: Option<Arc<str>>,
    pub(super) old_value: Option<Arc<str>>,
    pub(super) new_value: Option<Arc<str>>,
}

impl DomAttributeMutation {
    pub(super) fn new(
        target: DomHandle,
        local_name: &str,
        namespace: Option<&str>,
        old_value: Option<Arc<str>>,
        new_value: Option<&str>,
    ) -> Self {
        Self {
            target,
            local_name: Arc::from(local_name),
            namespace: namespace.map(Arc::from),
            old_value,
            new_value: new_value.map(Arc::from),
        }
    }

    pub fn target(&self) -> DomHandle {
        self.target
    }

    pub fn local_name(&self) -> &str {
        &self.local_name
    }

    pub fn namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    pub fn old_value(&self) -> Option<&str> {
        self.old_value.as_deref()
    }

    pub fn new_value(&self) -> Option<&str> {
        self.new_value.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomChildListMutation {
    pub(super) target: DomHandle,
    pub(super) added_nodes: Arc<[DomHandle]>,
    pub(super) removed_nodes: Arc<[DomHandle]>,
    pub(super) previous_sibling: Option<DomHandle>,
    pub(super) next_sibling: Option<DomHandle>,
}

fn shared_child_nodes(nodes: &[DomHandle]) -> Arc<[DomHandle]> {
    static EMPTY: std::sync::LazyLock<Arc<[DomHandle]>> =
        std::sync::LazyLock::new(|| Arc::from([]));
    if nodes.is_empty() {
        Arc::clone(&EMPTY)
    } else {
        Arc::from(nodes)
    }
}

impl DomChildListMutation {
    pub(super) fn new(
        previous: Option<&Self>,
        target: DomHandle,
        added_nodes: &[DomHandle],
        removed_nodes: &[DomHandle],
        previous_sibling: Option<DomHandle>,
        next_sibling: Option<DomHandle>,
    ) -> Self {
        // A move (including a fragment splice) removes exactly the nodes
        // it then inserts. Share only the immutable list, never the record
        // or its previous/next siblings. Never search earlier operations.
        let added_nodes = match previous {
            Some(removal) if removal.removed_nodes() == added_nodes => {
                removal.shared_removed_nodes()
            }
            _ => shared_child_nodes(added_nodes),
        };
        Self {
            target,
            added_nodes,
            removed_nodes: shared_child_nodes(removed_nodes),
            previous_sibling,
            next_sibling,
        }
    }

    pub fn target(&self) -> DomHandle {
        self.target
    }

    pub fn added_nodes(&self) -> &[DomHandle] {
        &self.added_nodes
    }

    pub fn shared_added_nodes(&self) -> Arc<[DomHandle]> {
        Arc::clone(&self.added_nodes)
    }

    pub fn removed_nodes(&self) -> &[DomHandle] {
        &self.removed_nodes
    }

    pub fn shared_removed_nodes(&self) -> Arc<[DomHandle]> {
        Arc::clone(&self.removed_nodes)
    }

    pub fn previous_sibling(&self) -> Option<DomHandle> {
        self.previous_sibling
    }

    pub fn next_sibling(&self) -> Option<DomHandle> {
        self.next_sibling
    }
}

impl DomMutationEffects {
    pub(in crate::native::host::mutation) fn mark_style_character_data_mutation(
        &mut self,
        target: DomHandle,
    ) {
        self.changed = true;
        self.style.mark_character_data_mutation(target);
    }

    /// No observer or debugger can see intermediate additions. A detached
    /// container needs only its own invalidation. A connected one also needs
    /// the new subtrees for structural selectors and inherited style.
    pub(in crate::native::host) fn initial_contents(
        dom: &mut crate::native::NativeDom,
        target: DomHandle,
        roots: Vec<DomHandle>,
    ) -> Self {
        let mut effects = Self::changed();
        effects.push_style_child_list_mutation(DomChildListMutation::new(
            None,
            target,
            &roots,
            &[],
            None,
            None,
        ));
        if !roots.is_empty() {
            effects.tree.connected_roots = roots;
            effects.mark_style_free_insertion(dom);
        }
        effects
    }

    pub(in crate::native::host::mutation) fn mark_style_child_list_mutation(
        &mut self,
        target: DomHandle,
        added_nodes: &[DomHandle],
        removed_nodes: &[DomHandle],
        previous_sibling: Option<DomHandle>,
        next_sibling: Option<DomHandle>,
    ) {
        if added_nodes.is_empty() && removed_nodes.is_empty() {
            return;
        }
        self.changed = true;
        let mutation = DomChildListMutation::new(
            self.style.child_list_mutations.last(),
            target,
            added_nodes,
            removed_nodes,
            previous_sibling,
            next_sibling,
        );
        self.push_style_child_list_mutation(mutation);
    }

    pub(super) fn push_style_child_list_mutation(&mut self, mutation: DomChildListMutation) {
        self.style.push_child_list_mutation(mutation);
    }
}
