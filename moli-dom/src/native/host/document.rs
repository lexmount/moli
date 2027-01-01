use super::super::{Document, DocumentReadyState};
use super::*;

pub(super) type ShadowTreeSlotSnapshot = (DomHandle, DomHandle, String, Vec<DomHandle>);

#[derive(Default)]
pub(super) struct SubtreeRemovalContext {
    pub(super) shadow_slots: Vec<ShadowTreeSlotSnapshot>,
    pub(super) shadow_hosts: Vec<DomHandle>,
    pub(super) open_popovers: Vec<DomHandle>,
}
use percent_encoding::percent_decode_str;

/// The indicated part of a document, if the fragment has a destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FragmentTarget {
    Element(DomHandle),
    Top,
}

impl DomHost {
    pub fn create_detached_html_document(&mut self) -> DomHandle {
        let url = self
            .dom
            .final_url()
            .cloned()
            .unwrap_or_else(|| Url::parse("about:blank").expect("static about:blank parses"));
        self.create_detached_html_document_with_url(url)
    }

    pub fn create_detached_html_document_with_url(&mut self, url: Url) -> DomHandle {
        self.create_detached_html_document_with_url_and_scripting(url, true)
    }

    pub fn create_detached_html_document_with_url_and_scripting(
        &mut self,
        url: Url,
        scripting_enabled: bool,
    ) -> DomHandle {
        self.create_detached_document(Document::new_html_with_scripting(url, scripting_enabled))
    }

    pub fn create_detached_xml_document(&mut self) -> DomHandle {
        let url = self
            .dom
            .final_url()
            .cloned()
            .unwrap_or_else(|| Url::parse("about:blank").expect("static about:blank parses"));
        self.create_detached_xml_document_with_url(url)
    }

    pub fn create_detached_xml_document_with_url(&mut self, url: Url) -> DomHandle {
        self.create_detached_document(Document::new_xml(url))
    }

    pub(super) fn create_detached_document(&mut self, document: Document) -> DomHandle {
        self.dom
            .create_node(NodeData::Document(Box::new(document)), None, false, false)
    }

    pub fn from_dom(dom: NativeDom) -> Self {
        let mut host = Self {
            dom,
            inherited_html: RefCell::default(),
            dom_version: Cell::new(0),
            document_layout_versions: RefCell::new(HashMap::new()),
            tracked_layout_changes: RefCell::default(),
            query_version: Cell::new(0),
            shadow_root_binding_version: Cell::new(0),
            connected_shadow_roots_version: Cell::new(0),
            document_tree_scope_versions: RefCell::new(HashMap::new()),
            id_index: RefCell::new(None),
            name_index: RefCell::new(None),
            input_form_id_index: RefCell::new(None),
            element_query_index: RefCell::new(ElementQueryIndex::default()),
            live_collection_cache: RefCell::new(HashMap::new()),
            shadow_roots_by_host: RefCell::new(HashMap::new()),
            shadow_hosts_by_root: RefCell::new(HashMap::new()),
            shadow_slot_name_indexes: RefCell::new(HashMap::new()),
            #[cfg(test)]
            shadow_slot_name_index_build_count: Cell::new(0),
            connected_shadow_roots_cache: RefCell::new(None),
            manual_slot_assignments: RefCell::new(HashMap::new()),
            child_browsing_context_host_candidates: RefCell::new(Vec::new()),
            declarative_tool_forms: HashSet::new(),
            svg_use_candidates: RefCell::new(None),
            shadow_disabled_custom_element_definitions: RefCell::new(HashSet::new()),
            element_focus: Cell::default(),
            pointer_focus: Cell::default(),
            space_pressed_control: Cell::new(None),
            select_picker: Cell::new(None),
            pointer_active_elements: RefCell::new(IndexSet::new()),
            hovered_elements: RefCell::new(IndexSet::new()),
            mutation_observer_records_enabled: Cell::new(false),
            devtools_mutation_records_enabled: Cell::new(false),
            editing_mutation_records_enabled: Cell::new(false),
        };
        host.update_all_document_targets_from_url();
        host.initialize_element_candidates();
        host
    }

    pub fn set_mutation_observer_records_enabled(&self, enabled: bool) {
        self.mutation_observer_records_enabled.set(enabled);
    }

    pub fn set_devtools_mutation_records_enabled(&self, enabled: bool) {
        self.devtools_mutation_records_enabled.set(enabled);
    }

    pub fn devtools_mutation_records_enabled(&self) -> bool {
        self.devtools_mutation_records_enabled.get()
    }

    pub fn replace_editing_mutation_records_enabled(&self, enabled: bool) -> bool {
        self.editing_mutation_records_enabled.replace(enabled)
    }

    pub fn editing_mutation_records_enabled(&self) -> bool {
        self.editing_mutation_records_enabled.get()
    }

    pub fn mutation_records_enabled(&self) -> bool {
        self.mutation_observer_records_enabled.get()
            || self.devtools_mutation_records_enabled()
            || self.editing_mutation_records_enabled()
    }

    pub fn register_shadow_disabled_custom_element_definition(&self, name: &str) {
        self.shadow_disabled_custom_element_definitions
            .borrow_mut()
            .insert(name.to_owned());
    }

    pub fn custom_element_definition_disables_shadow(&self, name: &str) -> bool {
        self.shadow_disabled_custom_element_definitions
            .borrow()
            .contains(name)
    }

    pub fn into_dom(self) -> NativeDom {
        self.dom
    }

    pub fn document_handle(&self) -> DomHandle {
        self.dom.document_node_id()
    }

    pub fn owner_document_handle(&self, handle: DomHandle) -> Option<DomHandle> {
        let node = self.node(handle)?;
        if node.is_document() {
            Some(handle)
        } else {
            node.owner_document()
        }
    }

    /// Resolves associated trees back to the node whose browsing-context
    /// document identity they share.
    ///
    /// Template contents have a separate inert owner `Document`, while shadow
    /// roots are associated with their host. External document-scoped node-id
    /// registries therefore use the outer host identity rather than treating
    /// either associated tree as a detached document.
    pub fn document_identity_handle(&self, handle: DomHandle) -> Option<DomHandle> {
        self.node(handle)?;
        let mut identity = handle;
        for _ in 0..=self.dom.len() {
            if let Some(host) = self.associated_tree_host_for_node(identity) {
                identity = host;
                continue;
            }
            return Some(identity);
        }
        None
    }

    fn associated_tree_host_for_node(&self, handle: DomHandle) -> Option<DomHandle> {
        let mut root = handle;
        while let Some(parent) = self.node(root).and_then(Node::parent_node) {
            root = parent;
        }
        let root_node = self.node(root)?;
        if !root_node.is_document_fragment() {
            return None;
        }
        if let Some(host) = self.shadow_root_host(root).or_else(|| {
            let owner_document = self
                .owner_document_handle(root)
                .unwrap_or_else(|| self.document_handle());
            let mut stack = vec![owner_document];
            while let Some(candidate) = stack.pop() {
                if self.shadow_root_handle(candidate) == Some(root) {
                    return Some(candidate);
                }
                stack.extend(self.child_handles(candidate));
            }
            None
        }) {
            return Some(host);
        }
        self.dom.nodes().find_map(|candidate| {
            candidate
                .as_element()
                .and_then(Element::template_contents)
                .filter(|contents| *contents == root)
                .map(|_| candidate.id())
        })
    }

    pub fn node(&self, handle: DomHandle) -> Option<&Node> {
        self.dom.node(handle)
    }

    pub fn node_mut(&mut self, handle: DomHandle) -> Option<&mut Node> {
        self.dom.node_mut(handle)
    }

    pub fn dom(&self) -> &NativeDom {
        &self.dom
    }

    /// Whether the main Document's title may have changed since the last
    /// check. Ordinary title reads leave this flag untouched.
    pub fn take_document_title_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dom.title_dirty)
    }

    pub fn query_version(&self) -> u64 {
        self.query_version.get()
    }

    pub fn dom_version(&self) -> u64 {
        self.dom_version.get()
    }

    /// Revision of the connected native layout inputs for one Document.
    /// CSS-only attribute changes are tracked by style invalidation.
    pub fn document_layout_version(&self, document: DomHandle) -> u64 {
        self.document_layout_versions
            .borrow()
            .get(&document)
            .copied()
            .unwrap_or(0)
    }

    pub fn shadow_root_binding_version(&self) -> u64 {
        self.shadow_root_binding_version.get()
    }

    /// Monotonic version of connected-shadow-root membership.
    ///
    /// Consumers can compare this together with
    /// [`Self::shadow_root_binding_version`] before cloning the cached binding
    /// snapshot. Ordinary DOM mutations that cannot add, remove, connect, or
    /// disconnect a shadow root leave both versions unchanged.
    pub fn connected_shadow_roots_version(&self) -> u64 {
        self.connected_shadow_roots_version.get()
    }

    /// Monotonic identity of one Document's connected ShadowRoot TreeScopes.
    ///
    /// This is deliberately document-local. The page-wide binding counters
    /// exist only to validate the shared connected-root lookup cache.
    pub fn document_tree_scope_version(&self, document: DomHandle) -> u64 {
        self.document_tree_scope_versions
            .borrow()
            .get(&document)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn record_mutation(
        &self,
        scope: MutationScope,
        layout_targets: impl IntoIterator<Item = DomHandle>,
    ) {
        self.record_mutation_with_layout_input(
            scope,
            layout_targets,
            LayoutInputChange::Native(LayoutTargetChange::Node),
        );
    }

    /// Marks a scroll offset baked into an embedded layout's paint and geometry.
    pub fn note_embedded_layout_scroll_change(&self, target: DomHandle) {
        self.record_mutation_with_layout_input(
            MutationScope::LocalState,
            [target],
            LayoutInputChange::Native(LayoutTargetChange::Scroll),
        );
    }

    pub(super) fn record_mutation_with_layout_input(
        &self,
        scope: MutationScope,
        layout_targets: impl IntoIterator<Item = DomHandle>,
        change: LayoutInputChange,
    ) {
        let revision = self.dom_version.get().saturating_add(1);
        self.dom_version.set(revision);
        for handle in layout_targets {
            if let Some(document) = self.layout_document_for_mutation_target(handle) {
                self.document_layout_versions
                    .borrow_mut()
                    .insert(document, revision);
                self.record_tracked_layout_target(document, handle, change);
            }
        }
        if matches!(scope, MutationScope::QueryState) {
            self.query_version
                .set(self.query_version.get().saturating_add(1));
            self.live_collection_cache.borrow_mut().clear();
        }
    }

    pub(super) fn layout_document_for_mutation_target(
        &self,
        handle: DomHandle,
    ) -> Option<DomHandle> {
        let node = self.node(handle)?;
        if node.is_document() {
            Some(handle)
        } else if node.is_connected() {
            node.owner_document()
        } else {
            // DOM isConnected also includes nodes in inactive Documents.
            None
        }
    }

    pub(super) fn record_shadow_root_binding_mutation(&self) {
        self.update_shadow_root_binding_version(true);
    }

    fn update_shadow_root_binding_version(&self, affects_connected_roots: bool) {
        let version = self.shadow_root_binding_version.get().saturating_add(1);
        self.shadow_root_binding_version.set(version);
        let mut cache = self.connected_shadow_roots_cache.borrow_mut();
        if affects_connected_roots {
            *cache = None;
        } else if let Some(snapshot) = cache.as_mut() {
            // The snapshot only contains connected (host, root) pairs. Detached
            // attachments and metadata changes leave those pairs unchanged.
            snapshot.shadow_root_binding_version = version;
        }
    }

    fn record_connected_shadow_roots_mutation(&self) {
        self.connected_shadow_roots_version
            .set(self.connected_shadow_roots_version.get().saturating_add(1));
        self.connected_shadow_roots_cache.borrow_mut().take();
    }

    pub(super) fn record_document_tree_scope_mutation(&self, document: DomHandle) {
        let mut versions = self.document_tree_scope_versions.borrow_mut();
        let version = versions.entry(document).or_default();
        *version = version.saturating_add(1);
    }

    fn record_document_tree_scope_mutations(&self, documents: impl IntoIterator<Item = DomHandle>) {
        let mut seen = HashSet::new();
        for document in documents {
            if seen.insert(document) {
                self.record_document_tree_scope_mutation(document);
            }
        }
    }

    pub(super) fn record_named_index_candidates_in_subtree(&self, root: DomHandle) {
        if self.id_index.borrow().is_none()
            && self.name_index.borrow().is_none()
            && self.input_form_id_index.borrow().is_none()
        {
            return;
        }
        for handle in self.dom.light_subtree_handles(root, true) {
            self.record_named_index_candidate(handle);
        }
    }

    pub(super) fn record_named_index_candidate(&self, handle: DomHandle) {
        let Some(element) = self.node(handle).and_then(Node::as_element) else {
            return;
        };
        if let Some(index) = self.id_index.borrow_mut().as_mut() {
            let previous = index.value_by_handle.get(&handle).map(AsRef::as_ref);
            let current = element.id();
            if previous != current {
                if let Some(document) = self.layout_document_for_mutation_target(handle)
                    && let Some(scope) = self.author_tree_scope(handle)
                {
                    for id in previous.into_iter().chain(current) {
                        self.record_tracked_svg_id(document, scope, id);
                    }
                }
                Self::update_named_element_index(index, handle, current);
            }
        }
        if let Some(index) = self.name_index.borrow_mut().as_mut() {
            Self::update_named_element_index(index, handle, element.name_attribute());
        }
        if let Some(index) = self.input_form_id_index.borrow_mut().as_mut() {
            Self::update_named_element_index(index, handle, Self::input_form_id(element));
        }
    }

    fn update_named_element_index(
        index: &mut NamedElementIndex,
        handle: DomHandle,
        current_value: Option<&str>,
    ) {
        if index.value_by_handle.get(&handle).map(AsRef::as_ref) == current_value {
            return;
        }
        if let Some(previous_value) = index.value_by_handle.remove(&handle) {
            let remove_key = index
                .handles_by_value
                .get_mut(&previous_value)
                .is_some_and(|handles| handles.remove(handle));
            if remove_key {
                index.handles_by_value.remove(&previous_value);
            }
        }
        if let Some(current_value) = current_value {
            let entry = index
                .handles_by_value
                .entry(ThinArcStr::from(current_value));
            let canonical_value = entry.key().clone();
            match entry {
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    entry.get_mut().insert(handle);
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(NamedElementHandles::One(handle));
                }
            }
            index.value_by_handle.insert(handle, canonical_value);
        }
    }

    // Tag indexes cover the entire arena. Allocation registers a candidate once,
    // and queries check its current tree scope and order after moves or adoption.
    pub(super) fn record_element_query_index_candidate(&self, handle: DomHandle) {
        let Some(element) = self.node(handle).and_then(Node::as_element) else {
            return;
        };
        self.element_query_index
            .borrow_mut()
            .record_materialized(handle, element);
        if element.is_svg_element("use") {
            self.svg_use_candidates
                .borrow_mut()
                .get_or_insert_with(Default::default)
                .insert(handle);
        }
    }

    /// Releases an unexposed subtree's live indexes before retiring its arena
    /// records. COW snapshots retain their own view of the old records.
    pub(super) fn retire_private_document(&mut self, document: DomHandle, allocations_end: usize) {
        let range = document.index()..allocations_end;
        self.dom.retire_stylesheet_candidate_tree_scope(document);
        self.document_layout_versions.borrow_mut().remove(&document);
        self.document_tree_scope_versions
            .borrow_mut()
            .remove(&document);
        self.child_browsing_context_host_candidates
            .borrow_mut()
            .retain(|handle| !range.contains(&handle.index()));
        self.retire_private_nodes(&range.map(DomHandle::new).collect::<Vec<_>>());
    }

    pub(super) fn retire_private_nodes(&mut self, retired: &[DomHandle]) {
        {
            let mut ids = self.id_index.borrow_mut();
            let mut names = self.name_index.borrow_mut();
            let mut queries = self.element_query_index.borrow_mut();
            let mut svg_uses = self.svg_use_candidates.borrow_mut();
            for &handle in retired {
                if let Some(index) = &mut *ids {
                    Self::update_named_element_index(index, handle, None);
                }
                if let Some(index) = &mut *names {
                    Self::update_named_element_index(index, handle, None);
                }
                if queries.has_materialized_index()
                    && let Some(element) = self.element(handle)
                {
                    queries.forget_materialized(handle, element);
                }
                self.declarative_tool_forms.remove(&handle);
                if let Some(candidates) = &mut *svg_uses {
                    candidates.swap_remove(&handle);
                }
            }
        }
        self.dom.retire_private_nodes(retired);
    }

    pub(super) fn rekey_qualified_name_query_index_candidate(
        &self,
        handle: DomHandle,
        previous_qualified_name: &str,
        current_qualified_name: &str,
    ) {
        self.element_query_index.borrow_mut().rekey_qualified_name(
            handle,
            previous_qualified_name,
            current_qualified_name,
        );
    }

    pub fn mark_subtree_connected_preserving_owner_document(&mut self, root: DomHandle) {
        self.forget_tracked_svg_id_changes();
        self.record_named_index_candidates_in_subtree(root);
        let mut touched_shadow_root = false;
        let mut touched_documents = HashSet::new();
        let mut stylesheet_owners = Vec::new();
        let mut stack = vec![root];
        while let Some(handle) = stack.pop() {
            let owner_document = self.node(handle).and_then(Node::owner_document);
            if let Some(node) = self.node_mut(handle) {
                node.set_tree_scope(owner_document, true, true);
            }
            if self.is_html_element_named(handle, "form") {
                self.refresh_tool_form_candidate(handle);
            }
            self.dom.update_open_dialog(handle, true);
            if self.shadow_root_handle(handle).is_some() {
                if let Some(document) = self.tree_scope_owner_document_for_shadow_host(handle) {
                    touched_documents.insert(document);
                }
                touched_shadow_root |= self.mark_shadow_tree_scope_for_subtree(
                    handle,
                    self.tree_scope_owner_document_for_shadow_host(handle),
                    true,
                    &mut stylesheet_owners,
                );
            }
            let mut children = self.child_handles(handle).collect::<Vec<_>>();
            children.reverse();
            stack.extend(children);
        }
        if touched_shadow_root {
            self.record_connected_shadow_roots_mutation();
            self.record_document_tree_scope_mutations(touched_documents);
        }
        self.record_mutation(MutationScope::QueryState, [root]);
    }

    pub fn mark_subtree_disconnected_preserving_owner_document(&mut self, root: DomHandle) {
        self.forget_tracked_svg_id_changes();
        let previous_document = self.layout_document_for_mutation_target(root);
        let mut touched_shadow_root = false;
        let mut touched_documents = HashSet::new();
        let mut stylesheet_owners = Vec::new();
        let mut stack = vec![root];
        while let Some(handle) = stack.pop() {
            let owner_document = self.node(handle).and_then(Node::owner_document);
            self.dom.disconnect_dialog(handle);
            if let Some(node) = self.node_mut(handle) {
                node.set_tree_scope(owner_document, false, false);
            }
            self.declarative_tool_forms.remove(&handle);
            if self.shadow_root_handle(handle).is_some() {
                if let Some(document) = self.tree_scope_owner_document_for_shadow_host(handle) {
                    touched_documents.insert(document);
                }
                touched_shadow_root |= self.mark_shadow_tree_scope_for_subtree(
                    handle,
                    self.tree_scope_owner_document_for_shadow_host(handle),
                    false,
                    &mut stylesheet_owners,
                );
            }
            let mut children = self.child_handles(handle).collect::<Vec<_>>();
            children.reverse();
            stack.extend(children);
        }
        if touched_shadow_root {
            self.record_connected_shadow_roots_mutation();
            self.record_document_tree_scope_mutations(touched_documents);
        }
        self.record_mutation(MutationScope::QueryState, previous_document);
    }

    fn tree_scope_owner_document_for_shadow_host(&self, handle: DomHandle) -> Option<DomHandle> {
        self.node(handle).and_then(|node| {
            if node.is_document() {
                Some(handle)
            } else {
                node.owner_document()
            }
        })
    }

    fn ensure_id_index(&self) {
        // Build lazily because most pages never use window named access. Keep
        // every current candidate, including detached nodes; lookup validates
        // current attributes, connectivity, and document order. That lets tree
        // moves and removals retain the index without document-wide rebuilds.
        if self.id_index.borrow().is_some() {
            return;
        }

        let mut index = NamedElementIndex::default();
        for node in self.dom.nodes() {
            let Some(id) = node.as_element().and_then(Element::id) else {
                continue;
            };
            Self::update_named_element_index(&mut index, node.id(), Some(id));
        }
        *self.id_index.borrow_mut() = Some(index);
    }

    fn ensure_name_index(&self) {
        // `name` lookup is separate from `id` so a name-only miss does not build
        // the id candidate index and vice versa.
        if self.name_index.borrow().is_some() {
            return;
        }

        let mut index = NamedElementIndex::default();
        for node in self.dom.nodes() {
            let Some(name) = node.as_element().and_then(Element::name_attribute) else {
                continue;
            };
            Self::update_named_element_index(&mut index, node.id(), Some(name));
        }
        *self.name_index.borrow_mut() = Some(index);
    }

    fn first_named_candidate_in_tree_scope(
        &self,
        root: DomHandle,
        candidates: &NamedElementHandles,
        matches: impl Fn(&Element) -> bool,
    ) -> Option<DomHandle> {
        let main_document = root == self.document_handle();
        candidates
            .iter()
            .copied()
            .filter(|&handle| {
                self.node(handle).is_some_and(|node| {
                    let in_scope = if main_document {
                        node.flags().in_document_tree() && node.owner_document() == Some(root)
                    } else {
                        self.root_node_handle(handle) == Some(root)
                    };
                    in_scope && node.as_element().is_some_and(&matches)
                })
            })
            .min_by(|left, right| self.compare_handles_in_document_order(*left, *right))
    }

    pub(super) fn sort_in_document_order(&self, handles: &mut [DomHandle]) {
        // Distinct nodes in a single tree have a unique document order.
        handles
            .sort_unstable_by(|&left, &right| self.compare_handles_in_document_order(left, right));
    }

    pub(super) fn compare_handles_in_document_order(
        &self,
        left: DomHandle,
        right: DomHandle,
    ) -> std::cmp::Ordering {
        let Some(left_node) = self.node(left) else {
            return std::cmp::Ordering::Greater;
        };
        let position = left_node.compare_document_position(&self.dom, right);
        if position & Node::DOCUMENT_POSITION_FOLLOWING != 0 {
            std::cmp::Ordering::Less
        } else if position & Node::DOCUMENT_POSITION_PRECEDING != 0 {
            std::cmp::Ordering::Greater
        } else {
            left.index().cmp(&right.index())
        }
    }

    /// Compare nodes in the order of a traversal that visits shadow children
    /// before light children. Ordinary document-position comparison treats
    /// different shadow trees as disconnected and cannot order these queries.
    pub fn compare_handles_in_shadow_including_tree_order(
        &self,
        left: DomHandle,
        right: DomHandle,
    ) -> std::cmp::Ordering {
        let ancestors = |handle| {
            let mut path = Vec::new();
            let mut current = Some(handle);
            while let Some(handle) = current {
                path.push(handle);
                current = self
                    .parent_node(handle)
                    .or_else(|| self.shadow_root_host(handle));
            }
            path.reverse();
            path
        };
        let left_path = ancestors(left);
        let right_path = ancestors(right);
        let common = left_path
            .iter()
            .zip(&right_path)
            .take_while(|(a, b)| a == b)
            .count();
        if common == 0 {
            return left.index().cmp(&right.index());
        }
        match (left_path.get(common), right_path.get(common)) {
            (Some(left), Some(right)) => {
                if self.is_shadow_root(*left) {
                    std::cmp::Ordering::Less
                } else if self.is_shadow_root(*right) {
                    std::cmp::Ordering::Greater
                } else {
                    self.compare_handles_in_document_order(*left, *right)
                }
            }
            _ => left_path.len().cmp(&right_path.len()),
        }
    }

    pub fn is_connected(&self, handle: DomHandle) -> bool {
        self.node(handle)
            .is_some_and(|node| node.flags().connected())
    }

    /// Returns whether the node's shadow-including root is a `Document`.
    ///
    /// This is the DOM Standard's connectedness test. It intentionally also
    /// counts nodes in secondary documents, whose internal lifecycle
    /// `connected` flag is false because they are not part of the host
    /// document tree.
    pub fn is_connected_to_document(&self, handle: DomHandle) -> bool {
        self.shadow_including_root_handle(handle)
            .and_then(|root| self.node(root))
            .is_some_and(Node::is_document)
    }

    pub fn popover_invoker(&self, handle: DomHandle) -> Option<DomHandle> {
        self.node(self.owner_document_handle(handle)?)?
            .as_document()?
            .popover_invokers()
            .get(&handle)
            .copied()
    }

    pub fn open_select_picker(&self) -> Option<DomHandle> {
        self.select_picker.get().map(|picker| picker.select)
    }

    pub fn set_open_select_picker(&self, select: Option<DomHandle>) {
        if self.open_select_picker() != select {
            self.select_picker
                .set(select.map(|select| super::types::SelectPicker {
                    select,
                    highlighted: None,
                }));
            self.record_mutation(MutationScope::QueryState, []);
        }
    }

    /// Highlighting an option in the picker does not change DOM selectedness.
    pub fn select_picker_highlight(&self) -> Option<DomHandle> {
        let picker = self.select_picker.get()?;
        let option = picker.highlighted?;
        (self.option_nearest_ancestor_select(option) == Some(picker.select)
            && !self.option_is_disabled(option))
        .then_some(option)
    }

    pub fn highlight_select_picker_option(&self, option: DomHandle) {
        if let Some(mut picker) = self.select_picker.get() {
            picker.highlighted = Some(option);
            self.select_picker.set(Some(picker));
        }
    }

    pub fn space_pressed_control(&self) -> Option<DomHandle> {
        self.space_pressed_control.get()
    }

    pub fn set_space_pressed_control(&self, control: Option<DomHandle>) {
        if self.space_pressed_control.replace(control) != control {
            self.record_mutation(MutationScope::QueryState, []);
        }
    }

    pub fn element_matches_active(&self, handle: DomHandle) -> bool {
        (self.space_pressed_control() == Some(handle)
            || self.pointer_active_elements.borrow().contains(&handle))
            && self.is_connected(handle)
    }

    pub fn pointer_active_element_handles(&self) -> Vec<DomHandle> {
        self.pointer_active_elements
            .borrow()
            .iter()
            .copied()
            .collect()
    }

    pub fn set_pointer_active_element_handles(&self, handles: Vec<DomHandle>) -> bool {
        self.set_pointer_state_handles(&self.pointer_active_elements, handles)
    }

    pub fn hovered_element_handles(&self) -> Vec<DomHandle> {
        self.hovered_elements
            .borrow()
            .iter()
            .copied()
            .filter(|handle| {
                self.node(*handle)
                    .is_some_and(|node| node.is_element() && node.is_connected())
            })
            .collect()
    }

    pub fn set_hovered_element_handles(&self, handles: Vec<DomHandle>) -> bool {
        self.set_pointer_state_handles(&self.hovered_elements, handles)
    }

    fn set_pointer_state_handles(
        &self,
        state: &RefCell<IndexSet<DomHandle>>,
        handles: Vec<DomHandle>,
    ) -> bool {
        let next = handles
            .into_iter()
            .filter(|handle| {
                self.node(*handle)
                    .is_some_and(|node| node.is_element() && node.is_connected())
            })
            .collect::<IndexSet<_>>();
        let mut current = state.borrow_mut();
        if *current == next {
            return false;
        }
        *current = next;
        // Pointer state is a selector input. The renderer invalidates the affected
        // styles and determines whether their damage requires layout.
        self.record_mutation(MutationScope::QueryState, []);
        true
    }

    pub fn clear_hovered_element_handles(&self) {
        let mut hovered = self.hovered_elements.borrow_mut();
        if hovered.is_empty() {
            return;
        }
        self.record_mutation(MutationScope::QueryState, hovered.drain(..));
    }

    pub(super) fn prune_disconnected_hovered_elements(&self) {
        self.hovered_elements
            .borrow_mut()
            .retain(|handle| self.is_connected(*handle));
    }

    pub fn element_matches_hover(&self, handle: DomHandle) -> bool {
        self.is_connected(handle) && self.hovered_elements.borrow().contains(&handle)
    }

    pub fn resolve_node(&self, node_id: NodeId) -> Option<DomHandle> {
        self.node(node_id).map(|_| node_id)
    }

    pub fn document_element_handle(&self) -> Option<DomHandle> {
        self.dom.document_element_handle()
    }

    pub fn document_head_handle(&self) -> Option<DomHandle> {
        self.dom.document_head_handle()
    }

    pub fn document_head_handle_for_document(
        &self,
        document_handle: DomHandle,
    ) -> Option<DomHandle> {
        self.dom.document_head_handle_for_document(document_handle)
    }

    pub fn document_body_handle(&self) -> Option<DomHandle> {
        self.dom.document_body_handle()
    }

    pub fn document_body_handle_for_document(
        &self,
        document_handle: DomHandle,
    ) -> Option<DomHandle> {
        self.dom
            .node(document_handle)?
            .as_document()?
            .body_handle(&self.dom, document_handle)
    }

    pub fn child_handles(&self, handle: DomHandle) -> impl Iterator<Item = DomHandle> + '_ {
        self.dom.child_ids(handle)
    }

    pub fn child_handles_reversed(
        &self,
        handle: DomHandle,
    ) -> impl Iterator<Item = DomHandle> + '_ {
        self.dom.child_ids_reversed(handle)
    }

    pub fn find_child(
        &self,
        handle: DomHandle,
        predicate: impl FnMut(DomHandle) -> bool,
    ) -> Option<DomHandle> {
        self.dom.find_child(handle, predicate)
    }

    pub fn nth_child(&self, handle: DomHandle, index: usize) -> Option<DomHandle> {
        self.child_handles(handle).nth(index)
    }

    pub fn child_index(&self, parent: DomHandle, child: DomHandle) -> Option<usize> {
        self.dom.child_index(parent, child)
    }

    pub fn first_child(&self, handle: DomHandle) -> Option<DomHandle> {
        self.dom.first_child(handle)
    }

    pub fn next_sibling(&self, handle: DomHandle) -> Option<DomHandle> {
        self.dom.next_sibling(handle)
    }

    pub fn clear_document_contents(&mut self) {
        let document_children = self
            .child_handles(self.document_handle())
            .collect::<Vec<_>>();
        for child in document_children {
            self.dom.detach_from_parent(child);
        }
        self.update_document_target_from_url(self.document_handle());
    }

    pub fn reset_html_document_shell(&mut self) {
        // A document-stream replacement removes the old document element from
        // the Document, but it does not dismantle that detached subtree. Old
        // node wrappers must continue to observe their original parent/child
        // relationships, as in Blink's Document::open/SetContent path.
        self.clear_document_contents();

        let document_element = self.create_element("html");
        let head = self.create_element("head");
        let body = self.create_element("body");

        let _ = self.append_child(self.document_handle(), document_element);
        let _ = self.append_child(document_element, head);
        let _ = self.append_child(document_element, body);
    }

    pub fn ensure_html_document_shell(&mut self) -> Option<DomHandle> {
        let document_element = match self.document_element_handle() {
            Some(document_element) => document_element,
            None => {
                let html = self
                    .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "html")
                    .expect("valid HTML element");
                let head = self
                    .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "head")
                    .expect("valid HTML element");
                let body = self
                    .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "body")
                    .expect("valid HTML element");
                let _ = self.append_child(self.document_handle(), html);
                let _ = self.append_child(html, head);
                let _ = self.append_child(html, body);
                return Some(body);
            }
        };

        if !self.is_html_element_named(document_element, "html") {
            return None;
        }

        let body = self.ensure_html_document_body()?;
        if self.document_head_handle().is_none() {
            let head = self
                .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "head")
                .expect("valid HTML element");
            let _ = self.insert_before(document_element, head, Some(body));
        }
        Some(body)
    }

    pub fn ensure_html_document_body(&mut self) -> Option<DomHandle> {
        if let Some(body) = self.document_body_handle() {
            return Some(body);
        }
        let document_element = self.document_element_handle()?;
        if !self.is_html_element_named(document_element, "html") {
            return None;
        }
        if self
            .child_handles(document_element)
            .any(|child| self.is_html_element_named(child, "frameset"))
        {
            return None;
        }

        let body = self
            .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "body")
            .expect("valid HTML element");
        let _ = self.append_child(document_element, body);
        Some(body)
    }

    pub fn element_by_id(&self, id: &str) -> Option<HostElementSnapshot> {
        let handle = self.element_handle_by_id(id)?;
        let NodeData::Element(_) = self.node(handle)?.data() else {
            return None;
        };
        Some(HostElementSnapshot {
            text_content: self.text_content(handle).unwrap_or_default(),
        })
    }

    pub fn element_handle_by_id(&self, id: &str) -> Option<DomHandle> {
        self.element_handle_by_id_in_tree_scope(self.document_handle(), id)
    }

    fn input_form_id(element: &Element) -> Option<&str> {
        if !element.is_html_input() {
            return None;
        }
        element
            .attribute_ns("", "form")
            .filter(|value| !value.is_empty())
    }

    pub(super) fn input_handles_referencing_forms<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> Vec<DomHandle> {
        if self.input_form_id_index.borrow().is_none() {
            let mut index = NamedElementIndex::default();
            for node in self.dom.nodes() {
                if let Some(id) = node.as_element().and_then(Self::input_form_id) {
                    Self::update_named_element_index(&mut index, node.id(), Some(id));
                }
            }
            *self.input_form_id_index.borrow_mut() = Some(index);
        }

        let index = self.input_form_id_index.borrow();
        let index = index.as_ref().expect("input form ID index initialized");
        ids.into_iter()
            .filter_map(|id| index.handles_by_value.get(id))
            .flat_map(|handles| handles.iter().copied())
            .collect()
    }

    pub fn element_handle_by_name(&self, name: &str) -> Option<DomHandle> {
        self.first_element_by_name_matching(self.document_handle(), name, |_| true)
    }

    fn first_element_by_name_matching(
        &self,
        root: DomHandle,
        name: &str,
        accepts: impl Fn(&Element) -> bool,
    ) -> Option<DomHandle> {
        self.ensure_name_index();
        let index = self.name_index.borrow();
        let candidates = index.as_ref()?.handles_by_value.get(name)?;
        self.first_named_candidate_in_tree_scope(root, candidates, |element| {
            element.name_attribute() == Some(name) && accepts(element)
        })
    }

    /// Whether any current element can match this legacy named-property key.
    ///
    /// This is deliberately independent of connectivity and document/tree scope:
    /// callers may use a miss to avoid a traversal, but must still validate the
    /// owner and scope on a hit. Reuse the incrementally maintained named indexes
    /// rather than caching misses (custom-element upgrades can change eligibility
    /// without changing an element's id or name).
    pub fn has_element_with_named_item_key(&self, key: &str) -> bool {
        self.visit_element_candidates_by_id_or_name(key, |handle| {
            if self
                .node(handle)
                .and_then(Node::as_element)
                .is_some_and(|element| element.matches_named_item_key(key))
            {
                std::ops::ControlFlow::Break(())
            } else {
                std::ops::ControlFlow::Continue(())
            }
        })
        .is_break()
    }

    /// Visit current id/name candidates once each, without restricting document,
    /// connectivity, or tree scope. Callers supply their eligibility rules and
    /// sort accepted nodes if needed. Breaking avoids building a result list or
    /// inspecting the remaining candidates for existence-only queries.
    pub fn visit_element_candidates_by_id_or_name<B>(
        &self,
        key: &str,
        mut visit: impl FnMut(DomHandle) -> std::ops::ControlFlow<B>,
    ) -> std::ops::ControlFlow<B> {
        if key.is_empty() {
            return std::ops::ControlFlow::Continue(());
        }
        self.ensure_id_index();
        self.ensure_name_index();
        let ids = self.id_index.borrow();
        let names = self.name_index.borrow();
        let ids = ids
            .as_ref()
            .and_then(|index| index.handles_by_value.get(key));
        let names = names
            .as_ref()
            .and_then(|index| index.handles_by_value.get(key));
        let candidates = ids.into_iter().flat_map(NamedElementHandles::iter).chain(
            names
                .into_iter()
                .flat_map(NamedElementHandles::iter)
                .filter(|handle| ids.is_none_or(|ids| !ids.contains(handle))),
        );
        for &handle in candidates {
            if self
                .node(handle)
                .and_then(Node::as_element)
                .is_some_and(|element| {
                    element.id() == Some(key) || element.name_attribute() == Some(key)
                })
            {
                visit(handle)?;
            }
        }
        std::ops::ControlFlow::Continue(())
    }

    pub fn element_handles_by_id_or_name_matching(
        &self,
        key: &str,
        mut accepts_name: impl FnMut(DomHandle) -> bool,
    ) -> Vec<DomHandle> {
        let document_handle = self.document_handle();
        let mut matches = Vec::new();
        let _ = self.visit_element_candidates_by_id_or_name(key, |handle| {
            if self.node(handle).is_some_and(|node| {
                node.flags().in_document_tree()
                    && node.owner_document() == Some(document_handle)
                    && node.as_element().is_some_and(|element| {
                        element.id() == Some(key)
                            || (element.name_attribute() == Some(key) && accepts_name(handle))
                    })
            }) {
                matches.push(handle);
            }
            std::ops::ControlFlow::<()>::Continue(())
        });
        self.sort_in_document_order(&mut matches);
        matches
    }

    pub fn element_handles_by_id_or_name_matching_in_subtree(
        &self,
        root: DomHandle,
        key: &str,
        mut accepts_name: impl FnMut(DomHandle) -> bool,
    ) -> Vec<DomHandle> {
        if root == self.document_handle() {
            return self.element_handles_by_id_or_name_matching(key, accepts_name);
        }

        let Some(root) = self.node(root) else {
            return Vec::new();
        };
        let mut matches = Vec::new();
        let _ = self.visit_element_candidates_by_id_or_name(key, |handle| {
            if root.contains(&self.dom, handle)
                && self
                    .node(handle)
                    .and_then(Node::as_element)
                    .is_some_and(|element| {
                        element.id() == Some(key)
                            || (element.name_attribute() == Some(key) && accepts_name(handle))
                    })
            {
                matches.push(handle);
            }
            std::ops::ControlFlow::<()>::Continue(())
        });
        self.sort_in_document_order(&mut matches);
        matches
    }

    pub fn element_handle_by_id_in_subtree(&self, root: DomHandle, id: &str) -> Option<DomHandle> {
        if root == self.document_handle() {
            return self.element_handle_by_id(id);
        }
        self.element_handle_in_subtree(root, |element| element.id() == Some(id))
    }

    /// Visit all current targets of one ID without sorting duplicates or
    /// materializing the unrelated name index.
    pub(super) fn visit_id_candidates_in_tree_scope(
        &self,
        root: DomHandle,
        id: &str,
        mut visit: impl FnMut(DomHandle),
    ) {
        if id.is_empty() {
            return;
        }
        self.ensure_id_index();
        let index = self.id_index.borrow();
        if let Some(candidates) = index
            .as_ref()
            .and_then(|index| index.handles_by_value.get(id))
        {
            for &candidate in candidates.iter() {
                if self.root_node_handle(candidate) == Some(root)
                    && self.element(candidate).and_then(Element::id) == Some(id)
                {
                    visit(candidate);
                }
            }
        }
    }

    /// Looks up an ID in a Document or ShadowRoot using the arena's shared
    /// candidates. DOM tree order resolves duplicates within that scope.
    pub fn element_handle_by_id_in_tree_scope(
        &self,
        root: DomHandle,
        id: &str,
    ) -> Option<DomHandle> {
        self.ensure_id_index();
        let index = self.id_index.borrow();
        let candidates = index.as_ref()?.handles_by_value.get(id)?;
        self.first_named_candidate_in_tree_scope(root, candidates, |element| {
            element.id() == Some(id)
        })
    }

    /// Finds the first matching descendant, excluding the root and shadow trees.
    /// ID equality uses DOMString code units, including unpaired surrogates.
    pub fn element_handle_by_id_in_descendants_utf16(
        &self,
        root: DomHandle,
        id: &[u16],
    ) -> Option<DomHandle> {
        if id.is_empty() {
            return None;
        }
        self.child_handles(root).find_map(|child| {
            self.element_handle_in_subtree(child, |element| {
                let Some(value) = element.attribute_ns("", "id") else {
                    return false;
                };
                match element.attribute_ns_utf16_units("", "id") {
                    Some(units) => units == id,
                    None => value.encode_utf16().eq(id.iter().copied()),
                }
            })
        })
    }

    pub fn element_handle_by_name_in_subtree(
        &self,
        root: DomHandle,
        name: &str,
    ) -> Option<DomHandle> {
        if root == self.document_handle() {
            return self.element_handle_by_name(name);
        }
        self.element_handle_in_subtree(root, |element| element.attribute("name") == Some(name))
    }

    fn element_handle_in_subtree(
        &self,
        root: DomHandle,
        mut matches: impl FnMut(&Element) -> bool,
    ) -> Option<DomHandle> {
        let mut stack = vec![root];
        while let Some(handle) = stack.pop() {
            if self
                .node(handle)
                .and_then(Node::as_element)
                .is_some_and(&mut matches)
            {
                return Some(handle);
            }
            let children = self.child_handles(handle).collect::<Vec<_>>();
            stack.extend(children.into_iter().rev());
        }
        None
    }

    pub fn document_url(&self) -> Option<&Url> {
        self.document_url_for_handle(self.document_handle())
    }

    pub fn document_url_for_handle(&self, document_handle: DomHandle) -> Option<&Url> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .map(|document| document.url())
    }

    pub fn document_content_type_for_handle(&self, document_handle: DomHandle) -> Option<&str> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .map(|document| document.content_type())
    }

    pub fn document_quirks_mode_for_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<selectors::matching::QuirksMode> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .map(Document::quirks_mode)
    }

    pub fn document_design_mode_enabled_for_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<bool> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .map(Document::design_mode_enabled)
    }

    pub fn set_document_design_mode_enabled_for_handle(
        &mut self,
        document_handle: DomHandle,
        design_mode_enabled: bool,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.design_mode_enabled() == design_mode_enabled {
            return false;
        }
        document.set_design_mode_enabled(design_mode_enabled);
        self.record_mutation(MutationScope::QueryState, [document_handle]);
        true
    }

    pub fn set_document_allow_declarative_shadow_roots_for_handle(
        &mut self,
        document_handle: DomHandle,
        allow: bool,
    ) {
        if let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        {
            document.set_allow_declarative_shadow_roots(allow);
        }
    }

    pub fn document_scripting_enabled_for_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<bool> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .map(Document::scripting_enabled)
    }

    pub fn document_base_url(&self) -> Option<Url> {
        self.document_base_url_for_handle(self.document_handle())
    }

    pub fn take_base_url_policy_checks(
        &mut self,
    ) -> Vec<crate::native::DocumentBaseUrlPolicyCheck> {
        self.dom.take_base_url_policy_checks()
    }

    pub fn reject_base_url_policy_check(
        &mut self,
        check: &crate::native::DocumentBaseUrlPolicyCheck,
    ) {
        self.dom.reject_base_url_policy_check(check);
    }

    pub fn document_base_url_for_handle(&self, document_handle: DomHandle) -> Option<Url> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .map(|document| document.base_url().clone())
    }

    pub fn document_base_target_for_handle(&self, document_handle: DomHandle) -> Option<&str> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .and_then(Document::base_target)
    }

    pub fn document_base_target(&self) -> Option<&str> {
        self.document_base_target_for_handle(self.document_handle())
    }

    pub fn document_ready_state(&self) -> Option<DocumentReadyState> {
        self.document_ready_state_for_handle(self.document_handle())
    }

    pub fn document_ready_state_for_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<DocumentReadyState> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .map(|document| document.ready_state())
    }

    pub fn document_default_language_for_handle(&self, document_handle: DomHandle) -> Option<&str> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .and_then(|document| document.default_language())
    }

    pub fn document_source_last_modified_for_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<f64> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .and_then(Document::source_last_modified_ms)
    }

    pub fn document_source_response_status_for_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<u16> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .and_then(Document::source_response_status)
    }

    pub fn document_default_language_for_node(&self, handle: DomHandle) -> Option<String> {
        let document_handle = self.owner_document_handle(handle)?;
        self.document_default_language_for_handle(document_handle)
            .map(str::to_owned)
    }

    pub fn set_document_url(&mut self, url: Url) -> bool {
        self.set_document_url_for_handle(self.document_handle(), url)
    }

    pub fn set_document_url_for_handle(&mut self, document_handle: DomHandle, url: Url) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.url() == &url {
            return false;
        }
        document.set_url(url);
        self.dom.process_base_element(document_handle, true);
        self.record_mutation(MutationScope::LocalState, [document_handle]);
        self.update_document_target_from_url(document_handle);
        true
    }

    pub fn set_document_fallback_base_url_for_handle(
        &mut self,
        document_handle: DomHandle,
        fallback_base_url: Option<Url>,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if !document.set_fallback_base_url(fallback_base_url) {
            return false;
        }
        self.dom.process_base_element(document_handle, true);
        self.record_mutation(MutationScope::LocalState, [document_handle]);
        true
    }

    pub fn document_character_set_for_handle(&self, document_handle: DomHandle) -> Option<&str> {
        Some(self.node(document_handle)?.as_document()?.character_set())
    }

    pub fn set_document_character_set_for_handle(
        &mut self,
        document_handle: DomHandle,
        character_set: &str,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.character_set() == character_set {
            return false;
        }
        document.set_character_set(character_set);
        self.record_mutation(MutationScope::LocalState, [document_handle]);
        true
    }

    pub fn set_document_content_type_for_handle(
        &mut self,
        document_handle: DomHandle,
        content_type: impl Into<String>,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        let content_type = content_type.into();
        if document.content_type() == content_type {
            return false;
        }
        document.set_content_type(content_type);
        self.record_mutation(MutationScope::LocalState, [document_handle]);
        true
    }

    pub fn set_document_scripting_enabled_for_handle(
        &mut self,
        document_handle: DomHandle,
        scripting_enabled: bool,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.scripting_enabled() == scripting_enabled {
            return false;
        }
        document.set_scripting_enabled(scripting_enabled);
        self.record_mutation(MutationScope::LocalState, [document_handle]);
        true
    }

    pub fn set_document_quirks_mode_for_handle(
        &mut self,
        document_handle: DomHandle,
        quirks_mode: selectors::matching::QuirksMode,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.quirks_mode() == quirks_mode {
            return false;
        }
        document.set_quirks_mode(quirks_mode);
        self.record_mutation(MutationScope::QueryState, [document_handle]);
        true
    }

    pub fn set_document_default_language_for_handle(
        &mut self,
        document_handle: DomHandle,
        language: Option<String>,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.response_language() == language.as_deref() {
            return false;
        }
        document.set_default_language(language);
        self.record_mutation(MutationScope::QueryState, [document_handle]);
        true
    }

    pub fn set_document_preferred_stylesheet_set_name(
        &mut self,
        document_handle: DomHandle,
        name: &str,
    ) -> bool {
        self.node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
            .is_some_and(|document| document.set_preferred_stylesheet_set_name(name))
    }

    pub fn set_document_source_last_modified_for_handle(
        &mut self,
        document_handle: DomHandle,
        timestamp_ms: Option<f64>,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.source_last_modified_ms() == timestamp_ms {
            return false;
        }
        document.set_source_last_modified_ms(timestamp_ms);
        self.record_mutation(MutationScope::QueryState, [document_handle]);
        true
    }

    pub fn set_document_source_response_status_for_handle(
        &mut self,
        document_handle: DomHandle,
        status: Option<u16>,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.source_response_status() == status {
            return false;
        }
        document.set_source_response_status(status);
        true
    }

    pub fn document_target_element(&self, document_handle: DomHandle) -> Option<DomHandle> {
        self.node(document_handle)
            .and_then(Node::as_document)
            .and_then(Document::css_target)
            .filter(|&target| self.node(target).is_some_and(Node::is_element))
    }

    pub fn set_document_target_element(
        &mut self,
        document_handle: DomHandle,
        target: Option<DomHandle>,
    ) -> bool {
        let target = target.filter(|handle| {
            self.node(*handle).is_some_and(|node| {
                node.is_element() && node.owner_document() == Some(document_handle)
            })
        });
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        let changed = document.set_css_target(target);
        if changed {
            self.record_mutation(MutationScope::QueryState, [document_handle]);
        }
        changed
    }

    pub fn element_matches_target(&self, handle: DomHandle) -> bool {
        let Some(node) = self.node(handle).filter(|node| node.is_element()) else {
            return false;
        };
        let Some(document_handle) = node.owner_document() else {
            return false;
        };
        self.document_target_element(document_handle) == Some(handle)
    }

    pub fn update_document_target_from_url(&mut self, document_handle: DomHandle) -> bool {
        let target = self.resolve_document_target_from_url(document_handle);
        self.set_document_target_element(document_handle, target)
    }

    pub fn update_all_document_targets_from_url(&mut self) {
        let documents: Vec<_> = self
            .dom
            .nodes()
            .iter()
            .filter(|node| node.is_document())
            .map(Node::id)
            .collect();
        for document in documents {
            self.update_document_target_from_url(document);
        }
    }

    /// Discover a fragment target while its initial Document is still being parsed.
    /// A target already selected by navigation survives DOM mutations.
    pub fn update_document_target_while_loading(&mut self, document_handle: DomHandle) {
        if self
            .node(document_handle)
            .and_then(Node::as_document)
            .is_some_and(|document| {
                document.css_target().is_none()
                    && document.ready_state() == DocumentReadyState::Loading
            })
        {
            self.update_document_target_from_url(document_handle);
        }
    }

    fn resolve_document_target_from_url(&self, document_handle: DomHandle) -> Option<DomHandle> {
        let fragment = self
            .node(document_handle)
            .and_then(Node::as_document)
            .and_then(|document| document.url().fragment())?;
        match self.resolve_fragment_target(document_handle, fragment)? {
            FragmentTarget::Element(element) => Some(element),
            FragmentTarget::Top => None,
        }
    }

    /// Keep :target, fragment scrolling and internal links on the same lookup path.
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#select-the-indicated-part
    pub fn resolve_fragment_target(
        &self,
        document: DomHandle,
        fragment: &str,
    ) -> Option<FragmentTarget> {
        if fragment.is_empty() {
            return Some(FragmentTarget::Top);
        }
        if let Some(element) = self.find_document_anchor(document, fragment) {
            return Some(FragmentTarget::Element(element));
        }
        let decoded = percent_decode_str(fragment).decode_utf8_lossy();
        if decoded != fragment
            && let Some(element) = self.find_document_anchor(document, &decoded)
        {
            return Some(FragmentTarget::Element(element));
        }
        decoded
            .eq_ignore_ascii_case("top")
            .then_some(FragmentTarget::Top)
    }

    /// Finds an ID or legacy named anchor without changing the document target.
    pub fn find_document_anchor(
        &self,
        document_handle: DomHandle,
        name: &str,
    ) -> Option<DomHandle> {
        if name.is_empty() || !self.node(document_handle).is_some_and(Node::is_document) {
            return None;
        }
        // A matching ID takes precedence over any legacy named anchor, even
        // when the anchor comes first in tree order.
        self.element_handle_by_id_in_tree_scope(document_handle, name)
            .or_else(|| {
                self.first_element_by_name_matching(document_handle, name, |element| {
                    element.is_html_element("a")
                })
            })
    }

    pub fn set_document_ready_state(&mut self, state: DocumentReadyState) -> bool {
        self.set_document_ready_state_for_handle(self.document_handle(), state)
    }

    pub fn set_document_ready_state_for_handle(
        &mut self,
        document_handle: DomHandle,
        state: DocumentReadyState,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.ready_state() == state {
            return false;
        }
        document.set_ready_state(state);
        // Readiness is document metadata. Layout mutations from event
        // listeners are recorded separately.
        self.record_mutation(MutationScope::LocalState, []);
        true
    }

    pub fn set_document_visibility_hidden_for_handle(
        &mut self,
        document_handle: DomHandle,
        hidden: bool,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        if document.visibility_hidden() == hidden {
            return false;
        }
        document.set_visibility_hidden(hidden);
        self.record_mutation(MutationScope::LocalState, [document_handle]);
        true
    }

    pub fn child_nodes(&self, handle: DomHandle) -> Option<Vec<DomHandle>> {
        self.node(handle)?;
        Some(self.child_handles(handle).collect())
    }

    pub fn create_element_without_attributes_for_document(
        &mut self,
        document_handle: DomHandle,
        local_name: String,
        namespace: String,
        prefix: Option<String>,
    ) -> DomHandle {
        self.allocate_element_for_document(
            document_handle,
            Element::new(local_name, namespace, prefix, Vec::new()),
            false,
        )
    }

    pub(in crate::native) fn allocate_element_for_document(
        &mut self,
        document_handle: DomHandle,
        element: Element,
        parser_created: bool,
    ) -> DomHandle {
        let is_child_browsing_context_host_candidate =
            is_html_frame_owner_candidate(element.local_name(), element.namespace());
        let node_id =
            self.dom
                .allocate_element_for_document(document_handle, element, parser_created);
        self.record_element_query_index_candidate(node_id);
        if is_child_browsing_context_host_candidate {
            let mut candidates = self.child_browsing_context_host_candidates.borrow_mut();
            if !candidates.contains(&node_id) {
                candidates.push(node_id);
            }
        }

        node_id
    }

    pub fn create_element(&mut self, local_name: &str) -> DomHandle {
        let handle = self.dom.create_element(local_name);
        self.record_element_query_index_candidate(handle);
        self.record_child_browsing_context_host_candidate_if_needed(handle, local_name, "");
        handle
    }

    pub fn create_element_ns(
        &mut self,
        namespace: Option<&str>,
        qualified_name: &str,
    ) -> Option<DomHandle> {
        let handle = self.dom.create_element_ns(namespace, qualified_name)?;
        self.record_element_query_index_candidate(handle);
        let (_, local_name) = super::super::split_qualified_name(qualified_name)?;
        self.record_child_browsing_context_host_candidate_if_needed(
            handle,
            local_name,
            namespace.unwrap_or_default(),
        );
        Some(handle)
    }

    pub fn create_element_with_parts(
        &mut self,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
    ) -> DomHandle {
        let handle = self
            .dom
            .create_element_with_parts(namespace, prefix, local_name);
        self.record_element_query_index_candidate(handle);
        self.record_child_browsing_context_host_candidate_if_needed(
            handle,
            local_name,
            namespace.unwrap_or_default(),
        );
        handle
    }

    pub fn child_browsing_context_host_candidate_handles(&self) -> Vec<DomHandle> {
        self.child_browsing_context_host_candidates
            .borrow()
            .iter()
            .copied()
            .filter(|handle| {
                self.node(*handle).is_some() && !self.is_svg_use_instance_member(*handle)
            })
            .collect()
    }

    /// Indexed frame owners in shadow-including order, including a frame root.
    pub fn child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
        &self,
        root: DomHandle,
    ) -> Vec<DomHandle> {
        if self.node(root).is_none() {
            return Vec::new();
        }
        if !self.is_connected(root) {
            let mut handles = Vec::new();
            let mut stack = vec![root];
            while let Some(handle) = stack.pop() {
                if self.is_child_browsing_context_host_candidate(handle) {
                    handles.push(handle);
                }
                stack.extend(self.child_handles_reversed(handle));
                if let Some(shadow_root) = self.shadow_root_handle(handle) {
                    stack.push(shadow_root);
                }
            }
            return handles;
        }

        let connected = self.is_connected(root);
        let mut handles = self
            .child_browsing_context_host_candidates
            .borrow()
            .iter()
            .copied()
            .filter(|handle| {
                self.is_child_browsing_context_host_candidate(*handle)
                    // Host-inclusive ancestry also crosses template.content.
                    // A connected frame tree must exclude those inert owners.
                    && (!connected || self.is_connected(*handle))
                    && self.is_host_including_inclusive_ancestor(root, *handle)
            })
            .collect::<Vec<_>>();
        handles.sort_unstable_by(|left, right| {
            self.compare_handles_in_shadow_including_tree_order(*left, *right)
        });
        handles.dedup();
        handles
    }

    pub fn compact_child_browsing_context_host_candidates(&self) {
        let mut seen = std::collections::HashSet::new();
        self.child_browsing_context_host_candidates
            .borrow_mut()
            .retain(|handle| {
                self.is_connected(*handle)
                    && self.is_child_browsing_context_host_candidate(*handle)
                    && seen.insert(*handle)
            });
    }

    fn initialize_element_candidates(&mut self) {
        let frames = self.child_browsing_context_host_candidates.get_mut();
        let uses = self.svg_use_candidates.get_mut();
        for node in self.dom.nodes() {
            let Some(element) = node.as_element() else {
                continue;
            };
            if is_html_frame_owner_candidate(element.local_name(), element.namespace()) {
                frames.push(node.id());
            }
            if node.flags().connected() && element.is_declarative_tool_form() {
                self.declarative_tool_forms.insert(node.id());
            }
            if element.is_svg_element("use") {
                uses.get_or_insert_with(Default::default).insert(node.id());
            }
        }
    }

    pub(super) fn record_child_browsing_context_host_candidate_if_needed(
        &self,
        handle: DomHandle,
        local_name: &str,
        namespace: &str,
    ) {
        if is_html_frame_owner_candidate(local_name, namespace) {
            let mut candidates = self.child_browsing_context_host_candidates.borrow_mut();
            if !candidates.contains(&handle) {
                candidates.push(handle);
            }
        }
    }

    pub(super) fn record_inserted_subtree_candidates_in_subtrees(
        &mut self,
        roots: &[DomHandle],
        effects: &mut DomMutationEffects,
    ) -> Vec<DomHandle> {
        let record_names = self.id_index.borrow().is_some()
            || self.name_index.borrow().is_some()
            || self.input_form_id_index.borrow().is_some();
        let mut shadow_hosts = Vec::new();
        let mut roots = roots.iter().map(|&root| (root, true));
        let mut stack = Vec::new();
        while let Some((handle, record_candidates)) = stack.pop().or_else(|| roots.next()) {
            if record_candidates && record_names {
                self.record_named_index_candidate(handle);
            }
            if record_candidates && let Some(element) = self.node(handle).and_then(Node::as_element)
            {
                if element.is_html_element("meta") {
                    effects.record_inserted_meta(handle);
                }
                self.record_child_browsing_context_host_candidate_if_needed(
                    handle,
                    element.local_name(),
                    element.namespace(),
                );
                if element.is_html_form() {
                    self.refresh_tool_form_candidate(handle);
                }
            }
            if self.shadow_root_handle(handle).is_some() {
                shadow_hosts.push(handle);
            }
            if let Some(contents) = self.dom.template_contents_fragment(handle) {
                stack.push((contents, false));
            }
            let mut child = self.first_child(handle);
            while let Some(handle) = child {
                stack.push((handle, record_candidates));
                child = self.next_sibling(handle);
            }
        }
        shadow_hosts
    }

    fn is_child_browsing_context_host_candidate(&self, handle: DomHandle) -> bool {
        self.node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                is_html_frame_owner_candidate(element.local_name(), element.namespace())
            })
            && !self.is_svg_use_instance_member(handle)
    }

    pub fn create_text_node(
        &mut self,
        data: impl Into<crate::native::DomStringValue>,
    ) -> DomHandle {
        self.dom.create_text_node(data)
    }

    pub fn create_text_node_for_document(
        &mut self,
        document_handle: DomHandle,
        data: impl Into<crate::native::DomStringValue>,
    ) -> DomHandle {
        self.dom
            .create_text_node_for_document(document_handle, data)
    }

    pub fn create_cdata_section(
        &mut self,
        data: impl Into<crate::native::DomStringValue>,
    ) -> DomHandle {
        self.dom.create_cdata_section(data)
    }

    pub fn create_cdata_section_for_document(
        &mut self,
        document_handle: DomHandle,
        data: impl Into<crate::native::DomStringValue>,
    ) -> DomHandle {
        self.dom
            .create_cdata_section_for_document(document_handle, data)
    }

    pub fn create_comment(&mut self, data: impl Into<crate::native::DomStringValue>) -> DomHandle {
        self.dom.create_comment(data)
    }

    pub fn create_comment_for_document(
        &mut self,
        document_handle: DomHandle,
        data: impl Into<crate::native::DomStringValue>,
    ) -> DomHandle {
        self.dom.create_comment_for_document(document_handle, data)
    }

    pub fn create_document_type(
        &mut self,
        name: impl Into<crate::native::DomStringValue>,
        public_id: impl Into<crate::native::DomStringValue>,
        system_id: impl Into<crate::native::DomStringValue>,
    ) -> DomHandle {
        self.dom.create_document_type(name, public_id, system_id)
    }

    pub fn create_document_type_for_document(
        &mut self,
        document_handle: DomHandle,
        name: impl Into<crate::native::DomStringValue>,
        public_id: impl Into<crate::native::DomStringValue>,
        system_id: impl Into<crate::native::DomStringValue>,
    ) -> DomHandle {
        self.dom
            .create_document_type_for_document(document_handle, name, public_id, system_id)
    }

    pub fn create_document(&mut self, url: url::Url) -> DomHandle {
        self.dom.create_document(url)
    }

    /// Initialize a fresh Document shell using the DOM node-cloning rules.
    pub fn initialize_document_clone_metadata(
        &mut self,
        document_handle: DomHandle,
        source: &Document,
    ) -> bool {
        let Some(document) = self
            .node_mut(document_handle)
            .and_then(|node| node.data_mut().as_document_mut())
        else {
            return false;
        };
        *document = source.clone_for_node();
        self.record_mutation(MutationScope::QueryState, [document_handle]);
        true
    }

    /// Keep the retired Document and its nodes addressable while admitting a
    /// fresh main Document into the same LocalWindow's DOM arena.
    pub fn replace_main_document(&mut self, document: &Document) -> DomHandle {
        self.element_focus.set(Default::default());
        self.space_pressed_control.set(None);
        self.select_picker.set(None);
        self.pointer_active_elements.borrow_mut().clear();
        self.hovered_elements.borrow_mut().clear();
        let handle = self.dom.replace_main_document(document);
        self.record_mutation(MutationScope::QueryState, [handle]);
        handle
    }

    pub fn create_document_fragment(&mut self) -> DomHandle {
        self.dom.create_document_fragment()
    }

    pub fn create_document_fragment_for_document(
        &mut self,
        document_handle: DomHandle,
    ) -> DomHandle {
        self.dom
            .create_document_fragment_for_document(document_handle)
    }

    pub fn create_processing_instruction_for_document(
        &mut self,
        document_handle: DomHandle,
        target: &str,
        data: impl Into<crate::native::DomStringValue>,
    ) -> DomHandle {
        self.dom
            .create_processing_instruction_for_document(document_handle, target, data)
    }

    pub fn attach_shadow_root(&mut self, host: DomHandle, mode: &str) -> Option<DomHandle> {
        self.attach_shadow_root_with_init(host, ShadowRootInit::new(mode))
    }

    pub fn attach_shadow_root_with_init(
        &mut self,
        host: DomHandle,
        init: ShadowRootInit,
    ) -> Option<DomHandle> {
        self.attach_shadow_root_with_init_effects(host, init)
            .map(|(root, _)| root)
    }

    pub fn attach_shadow_root_with_init_effects(
        &mut self,
        host: DomHandle,
        init: ShadowRootInit,
    ) -> Option<(DomHandle, DomMutationEffects)> {
        let focus_before = self.focus_before_tree_change(host, std::slice::from_ref(&host));
        let (root, mut effects) = self.attach_shadow_root_with_init_internal(host, init, false)?;
        self.finish_focus_tree_change(focus_before, false, false, &mut effects);
        Some((root, effects))
    }

    pub(super) fn attach_declarative_shadow_root_with_init(
        &mut self,
        host: DomHandle,
        init: ShadowRootInit,
    ) -> Option<DomHandle> {
        self.attach_shadow_root_with_init_internal(host, init, true)
            .map(|(root, _)| root)
    }

    fn attach_shadow_root_with_init_internal(
        &mut self,
        host: DomHandle,
        init: ShadowRootInit,
        declarative: bool,
    ) -> Option<(DomHandle, DomMutationEffects)> {
        let element = self.node(host).and_then(Node::as_element)?;
        if !can_host_shadow_root(element) {
            return None;
        }
        let existing_shadow_root = {
            self.shadow_roots_by_host
                .borrow()
                .get(&host)
                .map(|state| (state.handle, state.init.clone(), state.declarative))
        };
        if let Some((existing_root, existing_init, existing_declarative)) = existing_shadow_root {
            if !declarative && existing_declarative && existing_init.mode() == init.mode() {
                // Claiming a declarative root disconnects its children just like
                // explicit removals, even if the caller immediately refills it.
                let mut effects = DomMutationEffects::changed();
                for child in self.dom.child_ids(existing_root).collect::<Vec<_>>() {
                    effects.merge_distinct_child_removal(
                        self.remove_child_effects(existing_root, child),
                    );
                }
                if let Some(state) = self.shadow_roots_by_host.borrow_mut().get_mut(&host) {
                    state.declarative = false;
                }
                self.update_shadow_root_binding_version(false);
                return Some((existing_root, effects));
            }
            return None;
        }
        let root = self.create_document_fragment();
        self.bind_shadow_root(
            host,
            ShadowRootState {
                handle: root,
                init,
                kind: ShadowRootKind::Author,
                declarative,
                available_to_element_internals: declarative,
            },
        );
        Some((root, DomMutationEffects::changed()))
    }

    pub(super) fn bind_shadow_root(&mut self, host: DomHandle, state: ShadowRootState) {
        let root = state.handle;
        self.dom.set_document_fragment_host(root, host);
        let owner_document = self.node(host).and_then(Node::owner_document);
        let connected = self.is_connected(host);
        if state.kind.is_author() {
            self.dom.register_stylesheet_candidate_tree_scope(root);
        }
        self.dom
            .mark_subtree_tree_scope(root, owner_document, connected, false);
        self.shadow_roots_by_host.borrow_mut().insert(host, state);
        self.shadow_hosts_by_root.borrow_mut().insert(root, host);
        self.update_shadow_root_binding_version(connected);
        if connected && let Some(document) = owner_document {
            self.record_document_tree_scope_mutation(document);
        }
    }

    pub fn shadow_root_handle(&self, host: DomHandle) -> Option<DomHandle> {
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.handle)
    }

    pub fn author_shadow_root_handle(&self, host: DomHandle) -> Option<DomHandle> {
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .filter(|state| state.kind.is_author())
            .map(|state| state.handle)
    }

    pub fn author_shadow_root_host(&self, root: DomHandle) -> Option<DomHandle> {
        let host = self.shadow_root_host(root)?;
        (self.author_shadow_root_handle(host) == Some(root)).then_some(host)
    }

    pub fn has_shadow_root_in_subtree(&self, root: DomHandle) -> bool {
        let Some(root_node) = self.node(root) else {
            return false;
        };
        self.shadow_roots_by_host
            .borrow()
            .keys()
            .any(|host| root_node.contains(&self.dom, *host))
    }

    pub(super) fn sync_shadow_tree_scopes_for_inserted_subtrees(
        &mut self,
        inserted_roots: &[DomHandle],
        shadow_hosts: &[DomHandle],
        departed_connected_document: Option<DomHandle>,
    ) -> Vec<DomStylesheetOwnerChange> {
        // `insertBefore` performs an implicit removal when its child already
        // has a parent. Preserve that pre-splice membership here so one update
        // invalidates both the old and new Document TreeScope universes.
        let mut membership_documents: HashSet<DomHandle> =
            departed_connected_document.into_iter().collect();
        let mut stylesheet_owners = Vec::new();
        for &root in inserted_roots {
            let Some(node) = self.node(root) else {
                continue;
            };
            if self.containing_shadow_root(root).is_some() {
                self.dom.mark_subtree_tree_scope(
                    root,
                    node.owner_document(),
                    node.flags().connected(),
                    false,
                );
            }
        }
        for &host in shadow_hosts {
            let Some(node) = self.node(host) else {
                continue;
            };
            let connected = node.flags().connected();
            let owner_document = node.owner_document();
            let touched = self.mark_shadow_tree_scope_for_host(
                host,
                owner_document,
                connected,
                &mut stylesheet_owners,
            );
            if touched
                && connected
                && let Some(document) = owner_document
            {
                membership_documents.insert(document);
            }
        }
        if !membership_documents.is_empty() {
            self.record_connected_shadow_roots_mutation();
            self.record_document_tree_scope_mutations(membership_documents);
        }
        stylesheet_owners
            .into_iter()
            .map(|owner| {
                // A shadow host can join a windowless Document without
                // entering the active frame tree.
                DomStylesheetOwnerChange::tree_connection_changed(
                    owner,
                    self.is_connected_to_document(owner),
                    self.dom.stylesheet_candidate_tree_scope_for_node(owner),
                )
            })
            .collect()
    }

    pub(super) fn sync_shadow_tree_scopes_for_removed_subtree(
        &mut self,
        shadow_hosts: &[DomHandle],
        was_connected: bool,
    ) -> Vec<DomStylesheetOwnerChange> {
        let mut membership_documents = HashSet::new();
        let mut stylesheet_owners = Vec::new();
        for &host in shadow_hosts {
            let Some(node) = self.node(host) else {
                continue;
            };
            let owner_document = node.owner_document();
            let touched = self.mark_shadow_tree_scope_for_host(
                host,
                owner_document,
                node.flags().connected(),
                &mut stylesheet_owners,
            );
            if touched
                && was_connected
                && let Some(document) = owner_document
            {
                membership_documents.insert(document);
            }
        }
        if !membership_documents.is_empty() {
            self.record_connected_shadow_roots_mutation();
            self.record_document_tree_scope_mutations(membership_documents);
        }
        stylesheet_owners
            .into_iter()
            .map(|owner| {
                DomStylesheetOwnerChange::tree_connection_changed(
                    owner,
                    self.is_connected(owner),
                    self.dom.stylesheet_candidate_tree_scope_for_node(owner),
                )
            })
            .collect()
    }

    fn mark_shadow_tree_scope_for_host(
        &mut self,
        host: DomHandle,
        owner_document: Option<DomHandle>,
        connected: bool,
        stylesheet_owners: &mut Vec<DomHandle>,
    ) -> bool {
        let Some(shadow_root) = self.shadow_root_handle(host) else {
            return false;
        };
        for owner in self
            .dom
            .mark_subtree_tree_scope_collecting_stylesheet_owners(
                shadow_root,
                owner_document,
                connected,
                false,
            )
        {
            if !stylesheet_owners.contains(&owner) {
                stylesheet_owners.push(owner);
            }
        }
        let _ = self.mark_shadow_tree_scope_for_subtree(
            shadow_root,
            owner_document,
            connected,
            stylesheet_owners,
        );
        true
    }

    pub(super) fn mark_shadow_tree_scope_for_subtree(
        &mut self,
        root: DomHandle,
        owner_document: Option<DomHandle>,
        connected: bool,
        stylesheet_owners: &mut Vec<DomHandle>,
    ) -> bool {
        let mut touched_shadow_root = false;
        let mut stack = vec![(root, owner_document, connected)];
        while let Some((handle, owner_document, connected)) = stack.pop() {
            // A detached shadow tree may have lost its frame candidates to
            // compaction. Restore them during the existing connection walk.
            if !connected {
                self.declarative_tool_forms.remove(&handle);
            } else if let Some(element) = self.node(handle).and_then(Node::as_element) {
                self.record_child_browsing_context_host_candidate_if_needed(
                    handle,
                    element.local_name(),
                    element.namespace(),
                );
                if element.is_html_form() {
                    self.refresh_tool_form_candidate(handle);
                }
            }

            stack.extend(
                self.child_handles_reversed(handle)
                    .map(|child| (child, owner_document, connected)),
            );
            if let Some(contents) = self.dom.template_contents_fragment(handle) {
                let contents_document = self.node(contents).and_then(Node::owner_document);
                stack.push((contents, contents_document, false));
            }
            if let Some(shadow_root) = self.shadow_root_handle(handle) {
                for owner in self
                    .dom
                    .mark_subtree_tree_scope_collecting_stylesheet_owners(
                        shadow_root,
                        owner_document,
                        connected,
                        false,
                    )
                {
                    if !stylesheet_owners.contains(&owner) {
                        stylesheet_owners.push(owner);
                    }
                }
                touched_shadow_root = true;
                stack.push((shadow_root, owner_document, connected));
            }
        }
        touched_shadow_root
    }

    pub fn shadow_root_mode(&self, root: DomHandle) -> Option<String> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.init.mode().to_owned())
    }

    pub fn shadow_root_delegates_focus(&self, root: DomHandle) -> Option<bool> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.init.delegates_focus())
    }

    pub fn shadow_root_slot_assignment(&self, root: DomHandle) -> Option<String> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.init.slot_assignment().to_owned())
    }

    pub fn shadow_root_clonable(&self, root: DomHandle) -> Option<bool> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.init.clonable())
    }

    pub fn shadow_root_serializable(&self, root: DomHandle) -> Option<bool> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.init.serializable())
    }

    pub fn shadow_root_reference_target(&self, root: DomHandle) -> Option<Option<String>> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.init.reference_target().map(str::to_owned))
    }

    pub fn shadow_root_adopted_style_sheets(&self, root: DomHandle) -> Option<Option<String>> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.init.adopted_style_sheets().map(str::to_owned))
    }

    pub fn has_shadow_roots(&self) -> bool {
        !self.shadow_roots_by_host.borrow().is_empty()
    }

    pub fn shadow_root_uses_null_custom_element_registry(&self, root: DomHandle) -> Option<bool> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.init.null_custom_element_registry())
    }

    pub fn node_keeps_custom_element_registry_null(&self, handle: DomHandle) -> bool {
        self.node(handle).and_then(Node::as_element).map_or_else(
            || {
                self.shadow_root_uses_null_custom_element_registry(handle)
                    .unwrap_or(false)
            },
            Element::keeps_custom_element_registry_null,
        )
    }

    pub fn shadow_root_is_declarative(&self, root: DomHandle) -> Option<bool> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.declarative)
    }

    pub fn shadow_root_available_to_element_internals(&self, root: DomHandle) -> Option<bool> {
        let host = self.shadow_hosts_by_root.borrow().get(&root).copied()?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.available_to_element_internals)
    }

    pub fn set_shadow_root_available_to_element_internals(
        &mut self,
        root: DomHandle,
        available: bool,
    ) -> bool {
        let Some(host) = self.shadow_hosts_by_root.borrow().get(&root).copied() else {
            return false;
        };
        let changed = {
            let mut roots = self.shadow_roots_by_host.borrow_mut();
            let Some(state) = roots.get_mut(&host) else {
                return false;
            };
            if !state.kind.is_author() {
                return false;
            }
            if state.available_to_element_internals == available {
                return false;
            }
            state.available_to_element_internals = available;
            true
        };
        if changed {
            self.update_shadow_root_binding_version(false);
        }
        changed
    }

    pub fn reference_target_forwarded_handle(&self, host: DomHandle) -> Option<Option<DomHandle>> {
        let root = self.shadow_root_handle(host)?;
        let reference_target = self.shadow_root_reference_target(root)?;
        let Some(reference_target) = reference_target else {
            return Some(Some(host));
        };
        if reference_target.is_empty() {
            return Some(None);
        }
        Some(self.element_handle_by_id_in_subtree(root, &reference_target))
    }

    pub fn resolve_reference_target_chain(&self, handle: DomHandle) -> Option<DomHandle> {
        let mut current = Some(handle);
        for _ in 0..32 {
            let candidate = current?;
            match self.reference_target_forwarded_handle(candidate) {
                Some(Some(forwarded)) if forwarded != candidate => current = Some(forwarded),
                Some(Some(forwarded)) => return Some(forwarded),
                Some(None) => return None,
                None => return Some(candidate),
            }
        }
        None
    }

    pub fn set_shadow_root_reference_target(
        &mut self,
        root: DomHandle,
        reference_target: Option<String>,
    ) -> bool {
        let Some(host) = self.shadow_hosts_by_root.borrow().get(&root).copied() else {
            return false;
        };
        let changed = {
            let mut roots = self.shadow_roots_by_host.borrow_mut();
            let Some(state) = roots.get_mut(&host) else {
                return false;
            };
            if !state.kind.is_author() {
                return false;
            }
            if state.init.reference_target() == reference_target.as_deref() {
                return false;
            }
            state.init.set_reference_target(reference_target);
            true
        };
        if changed {
            // Reference-target forwarding changes live `labels` and form-control
            // resolution even though it is neither a tree nor an attribute
            // mutation. Keep it in the same query-version invalidation domain.
            self.record_mutation(MutationScope::QueryState, [host]);
        }
        changed
    }

    pub fn shadow_root_host(&self, root: DomHandle) -> Option<DomHandle> {
        self.shadow_hosts_by_root.borrow().get(&root).copied()
    }

    pub fn shadow_root_kind(&self, root: DomHandle) -> Option<ShadowRootKind> {
        let host = self.shadow_root_host(root)?;
        self.shadow_roots_by_host
            .borrow()
            .get(&host)
            .map(|state| state.kind.clone())
    }

    pub fn is_shadow_root(&self, handle: DomHandle) -> bool {
        self.shadow_hosts_by_root.borrow().contains_key(&handle)
    }

    pub fn declarative_shadow_roots_with_document_registry(&self) -> Vec<DomHandle> {
        self.shadow_roots_by_host
            .borrow()
            .values()
            .filter(|state| state.declarative && !state.init.null_custom_element_registry())
            .map(|state| state.handle)
            .collect()
    }

    pub fn snapshot_shadow_root_bindings(&self) -> Vec<ShadowRootBindingSnapshot> {
        self.shadow_roots_by_host
            .borrow()
            .iter()
            .map(|(&host, state)| ShadowRootBindingSnapshot {
                host,
                root: state.handle,
                init: state.init.clone(),
                kind: state.kind.clone(),
                declarative: state.declarative,
                available_to_element_internals: state.available_to_element_internals,
            })
            .collect()
    }

    pub fn snapshot_connected_shadow_root_bindings(&self) -> Vec<ConnectedShadowRootSnapshot> {
        let shadow_root_binding_version = self.shadow_root_binding_version.get();
        let connected_shadow_roots_version = self.connected_shadow_roots_version.get();
        if let Some(cache) = self.current_connected_shadow_roots_cache(
            shadow_root_binding_version,
            connected_shadow_roots_version,
        ) {
            return cache.bindings.clone();
        }
        let bindings = self
            .shadow_roots_by_host
            .borrow()
            .iter()
            .filter_map(|(&host, state)| {
                self.is_connected(host)
                    .then_some(ConnectedShadowRootSnapshot {
                        host,
                        root: state.handle,
                    })
            })
            .collect::<Vec<_>>();
        let bindings_by_host = bindings
            .iter()
            .map(|binding| (binding.host, binding.clone()))
            .collect();
        *self.connected_shadow_roots_cache.borrow_mut() = Some(CachedConnectedShadowRoots {
            shadow_root_binding_version,
            connected_shadow_roots_version,
            bindings: bindings.clone(),
            bindings_by_host,
        });
        bindings
    }

    pub fn snapshot_connected_shadow_root_bindings_related_to_light_tree_handle(
        &self,
        handle: DomHandle,
    ) -> Vec<ConnectedShadowRootSnapshot> {
        if handle == self.document_handle() {
            return self.snapshot_connected_shadow_root_bindings();
        }
        if self.node(handle).is_none() || self.containing_shadow_root(handle).is_some() {
            return Vec::new();
        }
        // A related binding can only come from a registered shadow root host.
        // Keep the common no-shadow-DOM case O(1): walking `handle`'s light
        // subtree here otherwise turns an unrelated style mutation at body or
        // document scope into a full DOM scan.
        if self.shadow_roots_by_host.borrow().is_empty() {
            return Vec::new();
        }

        let mut bindings = Vec::new();
        let mut seen_hosts = HashSet::new();
        let mut current = Some(handle);
        while let Some(candidate) = current {
            self.push_connected_shadow_root_binding_for_host(
                candidate,
                &mut bindings,
                &mut seen_hosts,
            );
            current = self.parent_node(candidate);
        }

        let mut stack = vec![handle];
        while let Some(candidate) = stack.pop() {
            self.push_connected_shadow_root_binding_for_host(
                candidate,
                &mut bindings,
                &mut seen_hosts,
            );
            let mut child = self.first_child(candidate);
            while let Some(current) = child {
                stack.push(current);
                child = self.next_sibling(current);
            }
        }

        bindings
    }

    fn push_connected_shadow_root_binding_for_host(
        &self,
        host: DomHandle,
        bindings: &mut Vec<ConnectedShadowRootSnapshot>,
        seen_hosts: &mut HashSet<DomHandle>,
    ) {
        if !seen_hosts.insert(host) {
            return;
        }
        if let Some(binding) = self.connected_shadow_root_binding_for_host(host) {
            bindings.push(binding);
        }
    }

    fn connected_shadow_root_binding_for_host(
        &self,
        host: DomHandle,
    ) -> Option<ConnectedShadowRootSnapshot> {
        let shadow_root_binding_version = self.shadow_root_binding_version.get();
        let connected_shadow_roots_version = self.connected_shadow_roots_version.get();
        if let Some(cache) = self.current_connected_shadow_roots_cache(
            shadow_root_binding_version,
            connected_shadow_roots_version,
        ) {
            return cache.bindings_by_host.get(&host).cloned();
        }
        self.is_connected(host)
            .then(|| self.shadow_root_handle(host))
            .flatten()
            .map(|root| ConnectedShadowRootSnapshot { host, root })
    }

    fn current_connected_shadow_roots_cache(
        &self,
        shadow_root_binding_version: u64,
        connected_shadow_roots_version: u64,
    ) -> Option<std::cell::Ref<'_, CachedConnectedShadowRoots>> {
        std::cell::Ref::filter_map(self.connected_shadow_roots_cache.borrow(), |cache| {
            cache.as_ref().filter(|cache| {
                cache.shadow_root_binding_version == shadow_root_binding_version
                    && cache.connected_shadow_roots_version == connected_shadow_roots_version
            })
        })
        .ok()
    }

    pub fn snapshot_connected_shadow_roots(&self) -> Vec<DomHandle> {
        let bindings = self.snapshot_connected_shadow_root_bindings();
        bindings.into_iter().map(|binding| binding.root).collect()
    }

    #[cfg(test)]
    pub fn snapshot_connected_shadow_root_bindings_for_test(
        &self,
    ) -> Vec<ConnectedShadowRootSnapshot> {
        let mut bindings = self.snapshot_connected_shadow_root_bindings();
        bindings.sort_by_key(|binding| binding.root.index());
        bindings
    }

    #[cfg(test)]
    pub fn snapshot_connected_shadow_roots_for_test(&self) -> Vec<DomHandle> {
        let mut roots = self.snapshot_connected_shadow_roots();
        roots.sort_by_key(|root| root.index());
        roots
    }

    #[cfg(test)]
    pub fn snapshot_connected_shadow_root_bindings_related_to_light_tree_handle_for_test(
        &self,
        handle: DomHandle,
    ) -> Vec<ConnectedShadowRootSnapshot> {
        let mut bindings =
            self.snapshot_connected_shadow_root_bindings_related_to_light_tree_handle(handle);
        bindings.sort_by_key(|binding| binding.root.index());
        bindings
    }

    #[cfg(test)]
    pub fn connected_shadow_roots_cache_versions_for_test(&self) -> Option<(u64, u64)> {
        self.connected_shadow_roots_cache
            .borrow()
            .as_ref()
            .map(|cache| {
                (
                    cache.shadow_root_binding_version,
                    cache.connected_shadow_roots_version,
                )
            })
    }

    #[cfg(test)]
    pub fn connected_shadow_roots_cache_binding_counts_for_test(&self) -> Option<(usize, usize)> {
        self.connected_shadow_roots_cache
            .borrow()
            .as_ref()
            .map(|cache| (cache.bindings.len(), cache.bindings_by_host.len()))
    }

    pub fn restore_shadow_root_bindings(&mut self, bindings: Vec<ShadowRootBindingSnapshot>) {
        self.forget_tracked_svg_id_changes();
        let mut restored = false;
        let mut membership_documents = HashSet::new();
        for binding in bindings {
            let host = binding.host;
            let root = binding.root;
            let host_exists = self.node(host).and_then(Node::as_element).is_some();
            let root_exists = self.node(root).is_some_and(Node::is_document_fragment);
            if !host_exists || !root_exists {
                continue;
            }
            if binding.kind.is_author() {
                self.dom.register_stylesheet_candidate_tree_scope(root);
            }
            self.dom.set_document_fragment_host(root, host);
            self.shadow_roots_by_host.borrow_mut().insert(
                host,
                ShadowRootState {
                    handle: root,
                    init: binding.init,
                    kind: binding.kind,
                    declarative: binding.declarative,
                    available_to_element_internals: binding.available_to_element_internals,
                },
            );
            self.shadow_hosts_by_root.borrow_mut().insert(root, host);
            if self.is_connected(host)
                && let Some(document) = self.owner_document_handle(host)
            {
                membership_documents.insert(document);
            }
            restored = true;
        }
        if restored {
            self.record_shadow_root_binding_mutation();
            self.record_document_tree_scope_mutations(membership_documents);
        }
    }

    pub fn containing_shadow_root(&self, handle: DomHandle) -> Option<DomHandle> {
        // `is_shadow_root` uses this same registry. Without any registered
        // root, no ancestor walk can find one, even for detached subtrees.
        if self.shadow_hosts_by_root.borrow().is_empty() {
            return None;
        }
        let mut current = Some(handle);
        while let Some(candidate) = current {
            if self.is_shadow_root(candidate) {
                return Some(candidate);
            }
            current = self.node(candidate).and_then(Node::parent_node);
        }
        None
    }

    pub fn root_node_handle(&self, handle: DomHandle) -> Option<DomHandle> {
        self.node(handle)?;
        let mut current = handle;
        loop {
            if self.is_shadow_root(current) {
                return Some(current);
            }
            let Some(parent) = self.node(current).and_then(Node::parent_node) else {
                return Some(current);
            };
            current = parent;
        }
    }

    pub(super) fn shadow_including_root_handle(&self, handle: DomHandle) -> Option<DomHandle> {
        let mut root = self.root_node_handle(handle)?;
        while self.is_shadow_root(root) {
            root = self.root_node_handle(self.shadow_root_host(root)?)?;
        }
        Some(root)
    }

    fn ensure_shadow_slot_name_index(&self, shadow_root: DomHandle) -> bool {
        if self
            .shadow_slot_name_indexes
            .borrow()
            .contains_key(&shadow_root)
        {
            return true;
        }
        if !self.is_shadow_root(shadow_root) {
            return false;
        }

        let slots_in_tree_order = self.collect_matching_elements(shadow_root, false, |candidate| {
            self.is_html_element_named(candidate, "slot")
        });
        let mut slots_by_name = HashMap::<String, Vec<DomHandle>>::new();
        for &slot in &slots_in_tree_order {
            slots_by_name
                .entry(self.slot_element_name(slot))
                .or_default()
                .push(slot);
        }
        self.shadow_slot_name_indexes.borrow_mut().insert(
            shadow_root,
            ShadowSlotNameIndex {
                slots_in_tree_order,
                slots_by_name,
            },
        );
        #[cfg(test)]
        self.shadow_slot_name_index_build_count.set(
            self.shadow_slot_name_index_build_count
                .get()
                .saturating_add(1),
        );
        true
    }

    fn shadow_slots_with_name(&self, shadow_root: DomHandle, slot_name: &str) -> Vec<DomHandle> {
        if !self.ensure_shadow_slot_name_index(shadow_root) {
            return Vec::new();
        }
        self.shadow_slot_name_indexes
            .borrow()
            .get(&shadow_root)
            .and_then(|index| index.slots_by_name.get(slot_name))
            .cloned()
            .unwrap_or_default()
    }

    fn first_shadow_slot_with_name(
        &self,
        shadow_root: DomHandle,
        slot_name: &str,
    ) -> Option<DomHandle> {
        if !self.ensure_shadow_slot_name_index(shadow_root) {
            return None;
        }
        self.shadow_slot_name_indexes
            .borrow()
            .get(&shadow_root)
            .and_then(|index| index.slots_by_name.get(slot_name))
            .and_then(|slots| slots.first())
            .copied()
    }

    fn shadow_slots_in_tree_order(&self, shadow_root: DomHandle) -> Vec<DomHandle> {
        if !self.ensure_shadow_slot_name_index(shadow_root) {
            return Vec::new();
        }
        self.shadow_slot_name_indexes
            .borrow()
            .get(&shadow_root)
            .map(|index| index.slots_in_tree_order.clone())
            .unwrap_or_default()
    }

    pub(super) fn invalidate_shadow_slot_name_index(&self, shadow_root: DomHandle) {
        self.shadow_slot_name_indexes
            .borrow_mut()
            .remove(&shadow_root);
    }

    pub(super) fn invalidate_shadow_slot_name_index_for_tree_parent(&self, parent: DomHandle) {
        let shadow_root = self
            .is_shadow_root(parent)
            .then_some(parent)
            .or_else(|| self.containing_shadow_root(parent));
        if let Some(shadow_root) = shadow_root {
            self.invalidate_shadow_slot_name_index(shadow_root);
        }
    }

    pub(super) fn invalidate_shadow_slot_name_index_for_attribute(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) {
        if namespace.is_some_and(|namespace| !namespace.is_empty())
            || !local_name.eq_ignore_ascii_case("name")
            || !self.is_html_element_named(handle, "slot")
        {
            return;
        }
        if let Some(shadow_root) = self.containing_shadow_root(handle) {
            self.invalidate_shadow_slot_name_index(shadow_root);
        }
    }

    #[cfg(test)]
    pub fn shadow_slot_name_index_build_count_for_test(&self) -> u64 {
        self.shadow_slot_name_index_build_count.get()
    }

    pub fn assigned_nodes_for_slot_with_options(
        &self,
        slot_handle: DomHandle,
        flatten: bool,
    ) -> Vec<DomHandle> {
        let mut visiting = Vec::new();
        self.assigned_nodes_for_slot_internal(slot_handle, flatten, &mut visiting)
    }

    fn assigned_nodes_for_slot_internal(
        &self,
        slot_handle: DomHandle,
        flatten: bool,
        visiting: &mut Vec<DomHandle>,
    ) -> Vec<DomHandle> {
        if !self.is_html_element_named(slot_handle, "slot") {
            return Vec::new();
        }
        let Some(shadow_root) = self.containing_shadow_root(slot_handle) else {
            return Vec::new();
        };
        let Some(host) = self.shadow_root_host(shadow_root) else {
            return Vec::new();
        };
        if self.shadow_root_slot_assignment(shadow_root).as_deref() == Some("manual") {
            let assigned = self.manual_assigned_nodes_for_slot(slot_handle, host);
            return self.flatten_slot_assignment(slot_handle, assigned, flatten, visiting);
        }
        let slot_name = self
            .node(slot_handle)
            .and_then(Node::as_element)
            .and_then(|element| element.attribute("name"))
            .unwrap_or_default()
            .to_owned();

        let is_first_matching_slot =
            self.first_shadow_slot_with_name(shadow_root, &slot_name) == Some(slot_handle);
        let assigned = if is_first_matching_slot {
            self.child_handles(host)
                .filter(|child| {
                    self.node(*child).is_some_and(Node::is_slottable)
                        && self.slot_name_for_node(*child) == slot_name
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        self.flatten_slot_assignment(slot_handle, assigned, flatten, visiting)
    }

    fn flatten_slot_assignment(
        &self,
        slot_handle: DomHandle,
        assigned: Vec<DomHandle>,
        flatten: bool,
        visiting: &mut Vec<DomHandle>,
    ) -> Vec<DomHandle> {
        if !flatten {
            return assigned;
        }
        if visiting.contains(&slot_handle) {
            return assigned;
        }
        visiting.push(slot_handle);

        let nodes = if assigned.is_empty() {
            self.child_handles(slot_handle)
                .filter(|&child| self.node(child).is_some_and(Node::is_slottable))
                .collect()
        } else {
            assigned
        };

        let mut flattened = Vec::new();
        for node in nodes {
            if self.is_html_element_named(node, "slot")
                && self.containing_shadow_root(node).is_some()
            {
                flattened.extend(self.assigned_nodes_for_slot_internal(node, true, visiting));
            } else {
                flattened.push(node);
            }
        }

        visiting.pop();
        flattened
    }

    fn manual_assigned_nodes_for_slot(
        &self,
        slot_handle: DomHandle,
        host: DomHandle,
    ) -> Vec<DomHandle> {
        self.manual_slot_assignments
            .borrow()
            .get(&slot_handle)
            .into_iter()
            .flatten()
            .copied()
            .filter(|node| self.is_slotable_host_child(*node, host))
            .collect()
    }

    fn is_slotable_host_child(&self, handle: DomHandle, host: DomHandle) -> bool {
        self.node(handle)
            .is_some_and(|node| node.is_slottable() && node.parent_node() == Some(host))
    }

    pub fn assigned_slot_for_node(&self, handle: DomHandle) -> Option<DomHandle> {
        let parent = self
            .node(handle)
            .filter(|node| node.is_slottable())
            .and_then(Node::parent_node)?;
        let shadow_root = self.shadow_root_handle(parent)?;
        if self.shadow_root_slot_assignment(shadow_root).as_deref() == Some("manual") {
            return self
                .manual_slot_assignments
                .borrow()
                .iter()
                .find_map(|(&slot, assigned)| {
                    if assigned.contains(&handle)
                        && self.containing_shadow_root(slot) == Some(shadow_root)
                    {
                        Some(slot)
                    } else {
                        None
                    }
                });
        }
        let slot_name = self.slot_name_for_node(handle);
        self.first_shadow_slot_with_name(shadow_root, &slot_name)
    }

    pub fn assign_nodes_to_slot(
        &self,
        slot_handle: DomHandle,
        nodes: Vec<DomHandle>,
    ) -> DomMutationEffects {
        if !self.is_html_element_named(slot_handle, "slot") {
            return DomMutationEffects::default();
        }
        let deduped = nodes.into_iter().collect::<IndexSet<_>>();
        let mut impacted_slots = vec![slot_handle];
        {
            let assignments = self.manual_slot_assignments.borrow();
            if assignments
                .get(&slot_handle)
                .into_iter()
                .flatten()
                .eq(&deduped)
            {
                return DomMutationEffects::default();
            }
            for (&assigned_slot, assigned_nodes) in assignments.iter() {
                if assigned_slot != slot_handle
                    && assigned_nodes.iter().any(|node| deduped.contains(node))
                {
                    impacted_slots.push(assigned_slot);
                }
            }
        }
        // A detached slot retains its manual list for later insertion. Only
        // slots currently in manual roots participate in notifications.
        impacted_slots.retain(|&slot| {
            self.containing_shadow_root(slot)
                .and_then(|root| self.shadow_root_slot_assignment(root))
                .as_deref()
                == Some("manual")
        });
        let focus_before = self.focus_before_slot_assignment();
        let before = impacted_slots
            .iter()
            .map(|&slot| (slot, self.assigned_nodes_for_slot_with_options(slot, false)))
            .collect::<Vec<_>>();

        let mut assignments = self.manual_slot_assignments.borrow_mut();
        for assigned in assignments.values_mut() {
            assigned.retain(|node| !deduped.contains(node));
        }
        assignments.insert(slot_handle, deduped.into_iter().collect());
        drop(assignments);

        let changes = before
            .into_iter()
            .filter_map(|(slot, previous)| {
                let assigned = self.assigned_nodes_for_slot_with_options(slot, false);
                (previous != assigned)
                    .then(|| DomSlotAssignmentChange::new(slot, previous, assigned))
            })
            .collect::<Vec<_>>();
        let changed_slots = changes
            .iter()
            .map(DomSlotAssignmentChange::slot)
            .collect::<Vec<_>>();
        if !changed_slots.is_empty() {
            self.inherited_html
                .borrow_mut()
                .note_slot_assignment_change();
            self.record_mutation(MutationScope::LocalState, changed_slots.iter().copied());
            for &slot in &changed_slots {
                self.note_tracked_layout_subtree(slot);
            }
        }
        let mut effects = DomMutationEffects::default();
        for slot in self.slots_in_tree_order(&impacted_slots) {
            if let Some(change) = changes.iter().find(|change| change.slot() == slot) {
                effects.add_slot_assignment_change(change.clone());
            } else {
                // A transfer between roots changes both manual lists even
                // though the node is still a child of only one host.
                effects.mark_changed_slot(slot);
            }
        }
        self.finish_focus_mutation(focus_before, &mut effects);
        effects
    }

    pub fn slots_in_tree_order(&self, slots: &[DomHandle]) -> Vec<DomHandle> {
        let mut roots = Vec::new();
        for &slot in slots {
            if let Some(root) = self
                .containing_shadow_root(slot)
                .or_else(|| self.root_node_handle(slot))
                && !roots.contains(&root)
            {
                roots.push(root);
            }
        }

        let mut ordered = Vec::new();
        for root in roots {
            let root_slots = if self.is_shadow_root(root) {
                self.shadow_slots_in_tree_order(root)
            } else {
                self.collect_matching_elements(root, false, |candidate| {
                    self.is_html_element_named(candidate, "slot")
                })
            };
            for slot in root_slots {
                if !slots.contains(&slot) {
                    continue;
                }
                if !ordered.contains(&slot) {
                    ordered.push(slot);
                }
            }
        }
        for &slot in slots {
            if !ordered.contains(&slot) {
                ordered.push(slot);
            }
        }
        ordered
    }

    fn matching_slots_for_host_child_with_name(
        &self,
        host: DomHandle,
        slot_name: &str,
    ) -> Vec<DomHandle> {
        let Some(shadow_root) = self.shadow_root_handle(host) else {
            return Vec::new();
        };
        self.shadow_slots_with_name(shadow_root, slot_name)
    }

    pub(super) fn subtree_removal_context(&self, root: DomHandle) -> SubtreeRemovalContext {
        let mut context = SubtreeRemovalContext::default();
        let mut stack = vec![root];
        while let Some(handle) = stack.pop() {
            if let Some(element) = self.node(handle).and_then(Node::as_element) {
                if element.popover_open() {
                    context.open_popovers.push(handle);
                }
                if element.is_html_element("slot")
                    && let Some(shadow_root) = self.containing_shadow_root(handle)
                {
                    context.shadow_slots.push((
                        shadow_root,
                        handle,
                        self.slot_element_name(handle),
                        self.assigned_nodes_for_slot_with_options(handle, false),
                    ));
                }
            }
            if let Some(shadow_root) = self.shadow_root_handle(handle) {
                context.shadow_hosts.push(handle);
                let open_in_shadow = self.shadow_including_subtree(shadow_root).filter(|&node| {
                    self.node(node)
                        .and_then(Node::as_element)
                        .is_some_and(|element| element.popover_open())
                });
                context.open_popovers.extend(open_in_shadow);
            }
            stack.extend(self.child_handles_reversed(handle));
        }
        context
    }

    fn shadow_tree_slots_in_subtrees(&self, roots: &[DomHandle]) -> Vec<ShadowTreeSlotSnapshot> {
        let mut stack = roots.iter().rev().copied().collect::<Vec<_>>();
        let mut slots = Vec::new();
        while let Some(handle) = stack.pop() {
            if self.is_html_element_named(handle, "slot")
                && let Some(shadow_root) = self.containing_shadow_root(handle)
            {
                slots.push((
                    shadow_root,
                    handle,
                    self.slot_element_name(handle),
                    self.assigned_nodes_for_slot_with_options(handle, false),
                ));
            }
            stack.extend(self.child_handles_reversed(handle));
        }
        slots
    }

    pub(super) fn slot_assignment_snapshots_for_host_child_names(
        &self,
        host: DomHandle,
        child: DomHandle,
        slot_names: &[&str],
    ) -> Vec<(DomHandle, Vec<DomHandle>)> {
        let Some(shadow_root) = self.shadow_root_handle(host) else {
            return Vec::new();
        };
        if self.shadow_root_slot_assignment(shadow_root).as_deref() == Some("manual") {
            return self
                .manual_slot_assignments
                .borrow()
                .iter()
                .filter(|&(&slot, assigned_nodes)| {
                    self.containing_shadow_root(slot) == Some(shadow_root)
                        && assigned_nodes.contains(&child)
                })
                .map(|(&slot, _assigned_nodes)| {
                    (slot, self.assigned_nodes_for_slot_with_options(slot, false))
                })
                .collect();
        }

        let mut slots = Vec::new();
        let mut seen_slots = HashSet::new();
        for &slot_name in slot_names {
            for slot in self.matching_slots_for_host_child_with_name(host, slot_name) {
                if seen_slots.insert(slot) {
                    slots.push(slot);
                }
            }
        }
        slots
            .into_iter()
            .map(|slot| (slot, self.assigned_nodes_for_slot_with_options(slot, false)))
            .collect()
    }

    pub(super) fn slot_assignment_snapshots_for_shadow_slot_names(
        &self,
        shadow_root: DomHandle,
        slot_names: &[&str],
    ) -> Vec<(DomHandle, Vec<DomHandle>)> {
        let mut slots = Vec::new();
        let mut seen_slots = HashSet::new();
        for &slot_name in slot_names {
            for slot in self.shadow_slots_with_name(shadow_root, slot_name) {
                if seen_slots.insert(slot) {
                    slots.push(slot);
                }
            }
        }
        slots
            .into_iter()
            .map(|slot| (slot, self.assigned_nodes_for_slot_with_options(slot, false)))
            .collect()
    }

    pub(super) fn slot_assignment_snapshots_for_inserted_shadow_tree_slots(
        &self,
        parent: DomHandle,
        inserted_roots: &[DomHandle],
    ) -> Vec<(DomHandle, Vec<DomHandle>)> {
        let shadow_root = if self.is_shadow_root(parent) {
            Some(parent)
        } else {
            self.containing_shadow_root(parent)
        };
        let Some(shadow_root) = shadow_root else {
            return Vec::new();
        };
        let mut slot_names = Vec::new();
        let mut seen_slot_names = HashSet::new();
        for &root in inserted_roots {
            for slot in self.collect_matching_elements(root, true, |candidate| {
                self.is_html_element_named(candidate, "slot")
            }) {
                let name = self.slot_element_name(slot);
                if !seen_slot_names.contains(name.as_str()) {
                    seen_slot_names.insert(name.clone());
                    slot_names.push(name);
                }
            }
        }
        let slot_names = slot_names.iter().map(String::as_str).collect::<Vec<_>>();
        self.slot_assignment_snapshots_for_shadow_slot_names(shadow_root, &slot_names)
    }

    pub(super) fn slot_assignment_snapshots_for_removed_shadow_tree_slots(
        &self,
        removed_slots: &[ShadowTreeSlotSnapshot],
    ) -> Vec<(DomHandle, Vec<DomHandle>)> {
        let mut snapshots = Vec::new();
        let mut seen = HashSet::new();
        for &(shadow_root, _slot, ref slot_name, _) in removed_slots {
            if !seen.insert((shadow_root, slot_name.as_str())) {
                continue;
            }
            snapshots.extend(
                self.slot_assignment_snapshots_for_shadow_slot_names(shadow_root, &[slot_name]),
            );
        }
        snapshots
    }

    fn record_slot_assignment_change(
        &self,
        effects: &mut DomMutationEffects,
        slot: DomHandle,
        previous: Vec<DomHandle>,
        current: Vec<DomHandle>,
    ) {
        if previous != current {
            // The changed slots cover both the old and new distributed
            // streams, including fallback children that appear or disappear.
            self.note_tracked_layout_subtree(slot);
            effects.mark_slot_assignment_change(slot, previous, current);
        }
    }

    pub(super) fn record_slot_assignment_changes_from_snapshots(
        &self,
        effects: &mut DomMutationEffects,
        snapshots: Vec<(DomHandle, Vec<DomHandle>)>,
    ) {
        for (slot, previous_assigned_nodes) in snapshots {
            let assigned_nodes = self.assigned_nodes_for_slot_with_options(slot, false);
            self.record_slot_assignment_change(
                effects,
                slot,
                previous_assigned_nodes,
                assigned_nodes,
            );
        }
    }

    pub(super) fn record_host_child_slot_changes_from_snapshots(
        &self,
        effects: &mut DomMutationEffects,
        mut snapshots: Vec<(DomHandle, Vec<DomHandle>)>,
    ) {
        // Preserve the existing slotchange order: slots whose concrete
        // assignment changed are recorded first, followed by every matching
        // slot in the original name/tree-order snapshot.
        for (slot, previous_assigned_nodes) in &mut snapshots {
            let assigned_nodes = self.assigned_nodes_for_slot_with_options(*slot, false);
            self.record_slot_assignment_change(
                effects,
                *slot,
                std::mem::take(previous_assigned_nodes),
                assigned_nodes,
            );
        }
        for (slot, _) in snapshots {
            effects.mark_changed_slot(slot);
        }
    }

    pub(super) fn record_slot_changes_for_inserted_shadow_tree_slots_in_subtrees(
        &self,
        effects: &mut DomMutationEffects,
        inserted_roots: &[DomHandle],
    ) {
        if inserted_roots
            .iter()
            .all(|root| !self.is_shadow_root(*root) && self.containing_shadow_root(*root).is_none())
        {
            return;
        }
        for (shadow_root, slot, slot_name, assigned_nodes) in
            self.shadow_tree_slots_in_subtrees(inserted_roots)
        {
            self.record_slot_assignment_change(effects, slot, Vec::new(), assigned_nodes);
            self.record_non_empty_slot_changes_for_shadow_tree_slot_name(
                effects,
                shadow_root,
                &slot_name,
            );
        }
    }

    pub(super) fn record_slot_changes_for_removed_shadow_tree_slots(
        &self,
        effects: &mut DomMutationEffects,
        removed_slots: &[ShadowTreeSlotSnapshot],
    ) {
        for &(shadow_root, slot, ref slot_name, ref previous_assigned_nodes) in removed_slots {
            self.record_slot_assignment_change(
                effects,
                slot,
                previous_assigned_nodes.clone(),
                Vec::new(),
            );
            self.record_non_empty_slot_changes_for_shadow_tree_slot_name(
                effects,
                shadow_root,
                slot_name,
            );
        }
    }

    pub(super) fn shadow_tree_slot_name_change(
        &self,
        handle: DomHandle,
        attribute_name: &str,
    ) -> Option<(DomHandle, String, Vec<DomHandle>)> {
        if !attribute_name.eq_ignore_ascii_case("name")
            || !self.is_html_element_named(handle, "slot")
        {
            return None;
        }
        let shadow_root = self.containing_shadow_root(handle)?;
        Some((
            shadow_root,
            self.slot_element_name(handle),
            self.assigned_nodes_for_slot_with_options(handle, false),
        ))
    }

    pub(super) fn record_slot_changes_for_shadow_tree_slot_name_change(
        &self,
        effects: &mut DomMutationEffects,
        shadow_root: DomHandle,
        slot: DomHandle,
        prior_name: &str,
        prior_assigned_nodes: &[DomHandle],
    ) {
        let current_name = self.slot_element_name(slot);
        if current_name == prior_name {
            return;
        }
        self.record_slot_assignment_change(
            effects,
            slot,
            prior_assigned_nodes.to_vec(),
            self.assigned_nodes_for_slot_with_options(slot, false),
        );
        self.record_non_empty_slot_changes_for_shadow_tree_slot_name(
            effects,
            shadow_root,
            prior_name,
        );
        self.record_non_empty_slot_changes_for_shadow_tree_slot_name(
            effects,
            shadow_root,
            &current_name,
        );
    }

    fn record_non_empty_slot_changes_for_shadow_tree_slot_name(
        &self,
        effects: &mut DomMutationEffects,
        shadow_root: DomHandle,
        slot_name: &str,
    ) {
        for slot in self.shadow_slots_with_name(shadow_root, slot_name) {
            if !self
                .assigned_nodes_for_slot_with_options(slot, false)
                .is_empty()
            {
                effects.mark_changed_slot(slot);
            }
        }
    }

    pub(super) fn record_slot_fallback_child_change(
        &self,
        effects: &mut DomMutationEffects,
        parent: DomHandle,
    ) {
        if self.is_html_element_named(parent, "slot")
            && self.containing_shadow_root(parent).is_some()
        {
            effects.mark_changed_slot(parent);
        }
    }

    pub(super) fn slot_name_for_node(&self, handle: DomHandle) -> String {
        self.dom.get_attribute(handle, "slot").unwrap_or_default()
    }

    fn slot_element_name(&self, handle: DomHandle) -> String {
        self.dom.get_attribute(handle, "name").unwrap_or_default()
    }

    pub fn create_processing_instruction(
        &mut self,
        target: &str,
        data: impl Into<crate::native::DomStringValue>,
    ) -> DomHandle {
        self.dom.create_processing_instruction(target, data)
    }
}

fn can_host_shadow_root(element: &Element) -> bool {
    if element.namespace() != "http://www.w3.org/1999/xhtml" {
        return false;
    }
    if element.local_name().contains('-') {
        return true;
    }
    matches!(
        element.local_name(),
        "article"
            | "aside"
            | "blockquote"
            | "body"
            | "div"
            | "footer"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "main"
            | "nav"
            | "p"
            | "section"
            | "span"
    )
}
