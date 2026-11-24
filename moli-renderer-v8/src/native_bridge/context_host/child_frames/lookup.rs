use super::*;
use crate::{dom::native::Node, native_bridge::OwnerDispatchScope};
use std::collections::HashSet;

impl PageScriptHost {
    #[cfg(test)]
    pub(crate) fn child_browsing_context_has_cached_snapshot_for_test(
        &self,
        handle: DomHandle,
    ) -> bool {
        self.child_browsing_contexts
            .get(&handle)
            .is_some_and(ChildBrowsingContextEntry::has_cached_snapshot)
    }

    pub(crate) fn child_browsing_context_count(&self) -> usize {
        self.top_level_child_browsing_context_handles_in_frame_tree_order()
            .len()
    }

    pub(crate) fn child_browsing_context_count_for_document(&self, document: DomHandle) -> usize {
        self.window_child_browsing_context_handles_for_document(document)
            .len()
    }

    pub(crate) fn child_browsing_context_handles_in_document_order(&self) -> Vec<DomHandle> {
        self.child_browsing_context_handles_in_document_order_for_document(self.document_handle())
    }

    pub(crate) fn child_browsing_context_handles_in_document_order_for_document(
        &self,
        document: DomHandle,
    ) -> Vec<DomHandle> {
        let mut handles = Vec::new();
        self.collect_child_browsing_context_handles_in_document_order_from_document(
            document,
            &mut handles,
        );
        handles
    }

    pub(crate) fn child_browsing_context_popup_owner_id(&self, handle: DomHandle) -> Option<u64> {
        let owner_document = self
            .dom_host()
            .node(handle)
            .and_then(|node| node.owner_document())?;
        self.lightweight_popup_id_for_document_handle(owner_document)
    }

    pub(in crate::native_bridge::context_host) fn child_browsing_context_root_scope(
        &self,
        handle: DomHandle,
    ) -> Option<OwnerDispatchScope> {
        let mut owner = self.owner_dispatch_scope_for_node(handle)?;
        while let OwnerDispatchScope::Child(parent) = owner {
            owner = self.owner_dispatch_scope_for_node(parent)?;
        }
        Some(owner)
    }

    pub(in crate::native_bridge::context_host) fn collect_child_browsing_context_handles_in_document_order_from_document(
        &self,
        document: DomHandle,
        out: &mut Vec<DomHandle>,
    ) {
        // This query projects existing contexts. An empty context registry
        // cannot contribute a handle, so avoid walking the document.
        if self.child_browsing_contexts.is_empty() {
            return;
        }
        let mut visited_documents = HashSet::new();
        let mut visited_handles = HashSet::new();
        self.collect_child_browsing_context_handles_in_document_order_from_document_inner(
            document,
            out,
            &mut visited_documents,
            &mut visited_handles,
        );
    }

    fn collect_child_browsing_context_handles_in_document_order_from_document_inner(
        &self,
        document: DomHandle,
        out: &mut Vec<DomHandle>,
        visited_documents: &mut HashSet<DomHandle>,
        visited_handles: &mut HashSet<DomHandle>,
    ) {
        if !visited_documents.insert(document) {
            return;
        }
        let mut local_handles = Vec::new();
        self.collect_child_browsing_context_host_handles(document, &mut local_handles);
        local_handles.retain(|handle| self.child_browsing_contexts.contains_key(handle));
        for handle in local_handles {
            if !visited_handles.insert(handle) {
                continue;
            }
            out.push(handle);
            if let Some(child_document) = self.child_browsing_context_document_handle(handle) {
                self.collect_child_browsing_context_handles_in_document_order_from_document_inner(
                    child_document,
                    out,
                    visited_documents,
                    visited_handles,
                );
            }
        }
    }

    pub(crate) fn top_level_child_browsing_context_handles_in_document_order(
        &self,
    ) -> Vec<DomHandle> {
        self.child_browsing_context_handles_in_document_order()
            .into_iter()
            .filter(|handle| self.child_browsing_context_parent_handle(*handle).is_none())
            .collect()
    }

    pub(crate) fn top_level_child_browsing_context_handles_in_frame_tree_order(
        &self,
    ) -> Vec<DomHandle> {
        self.child_browsing_contexts
            .keys()
            .copied()
            .filter(|handle| self.child_browsing_context_parent_handle(*handle).is_none())
            .collect()
    }

    pub(crate) fn child_browsing_context_direct_frame_handles_for_document(
        &self,
        document: DomHandle,
    ) -> Vec<DomHandle> {
        self.child_browsing_contexts
            .keys()
            .copied()
            .filter(|handle| {
                self.dom_host().node(*handle).and_then(Node::owner_document) == Some(document)
            })
            .collect()
    }

    pub(in crate::native_bridge::context_host) fn window_child_browsing_context_handles_for_document(
        &self,
        document: DomHandle,
    ) -> Vec<DomHandle> {
        // A frame inside a shadow tree still owns a browsing context, but it is
        // not exposed through the containing Window's indexed properties.
        self.child_browsing_context_direct_frame_handles_for_document(document)
            .into_iter()
            .filter(|handle| {
                self.dom_host()
                    .node(*handle)
                    .is_some_and(|node| node.flags().in_document_tree())
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn child_browsing_context_handle_by_index(&self, index: usize) -> Option<DomHandle> {
        // Tests use this to inspect the global frame-tree projection rather
        // than one Window's scoped indexed properties.
        self.top_level_child_browsing_context_handles_in_frame_tree_order()
            .into_iter()
            .nth(index)
    }

    pub(crate) fn child_browsing_context_handle_by_index_for_document(
        &self,
        document: DomHandle,
        index: usize,
    ) -> Option<DomHandle> {
        // Window indexed/named interceptors hit this on every miss.
        if self.child_browsing_contexts.is_empty() {
            return None;
        }
        self.window_child_browsing_context_handles_for_document(document)
            .into_iter()
            .nth(index)
    }

    pub(crate) fn child_browsing_context_child_frame_handles(
        &self,
        parent: DomHandle,
    ) -> Vec<DomHandle> {
        self.child_browsing_context_document_handle(parent)
            .map(|document| self.child_browsing_context_direct_frame_handles_for_document(document))
            .unwrap_or_default()
    }

    pub(crate) fn child_browsing_context_direct_host_handles(
        &self,
        parent: DomHandle,
    ) -> Vec<DomHandle> {
        let Some(document) = self.child_browsing_context_document_handle(parent) else {
            return Vec::new();
        };
        let mut handles = Vec::new();
        self.collect_child_browsing_context_host_handles(document, &mut handles);
        handles.retain(|handle| {
            self.dom_host().node(*handle).and_then(Node::owner_document) == Some(document)
        });
        handles
    }

    pub(crate) fn child_browsing_context_parent_handle(
        &self,
        handle: DomHandle,
    ) -> Option<DomHandle> {
        let owner_document = self
            .dom_host()
            .node(handle)
            .and_then(Node::owner_document)?;
        if owner_document == self.document_handle() {
            return None;
        }
        self.child_browsing_context_document_handles
            .iter()
            .find_map(|(child_handle, document_handle)| {
                (*document_handle == owner_document).then_some(*child_handle)
            })
    }

    pub(crate) fn child_browsing_context_handle_by_name(&self, key: &str) -> Option<DomHandle> {
        // Keep the common no-frame named-property miss cheap.
        if self.child_browsing_contexts.is_empty() {
            return None;
        }
        if !self.child_browsing_context_name_exists(key) {
            return None;
        }
        self.child_browsing_context_handles_in_document_order()
            .into_iter()
            .find(|handle| {
                self.child_browsing_contexts
                    .get(handle)
                    .is_some_and(|entry| entry.matches_browsing_context_name(key))
            })
    }

    pub(crate) fn child_browsing_context_named_child_handle(
        &self,
        parent: Option<DomHandle>,
        key: &str,
        reader: Option<DomHandle>,
    ) -> Option<DomHandle> {
        // Deduplicate before filtering by origin: a cross-origin first match
        // must not expose a later same-origin child with the same target name.
        let handle = self.child_browsing_context_named_object_handle(parent, key)?;
        if self.child_browsing_context_child_is_same_origin(parent, handle) {
            return Some(handle);
        }

        // Chromium also resolves an embedder-provided name for a same-origin
        // sibling. Do not expose a name chosen by the child via window.name.
        let reader = reader?;
        (reader != handle
            && self.child_browsing_context_parent_handle(reader) == parent
            && self.dom_host().get_attribute(handle, "name").as_deref() == Some(key)
            && self.child_browsing_context_child_is_same_origin(Some(reader), handle))
        .then_some(handle)
    }

    pub(crate) fn child_browsing_context_child_is_same_origin(
        &self,
        parent: Option<DomHandle>,
        child: DomHandle,
    ) -> bool {
        let parent = match parent {
            Some(parent) => self.child_window_access_origin(parent),
            None => self.main_window_access_origin(),
        };
        parent
            .zip(self.child_window_access_origin(child))
            .is_some_and(|(parent, child)| parent.is_same_origin(&child))
    }

    // Named objects also include cross-origin children when a Document's
    // id/name exposure independently supplies the supported property name.
    pub(crate) fn child_browsing_context_named_object_handle(
        &self,
        parent: Option<DomHandle>,
        key: &str,
    ) -> Option<DomHandle> {
        if key.is_empty() || self.child_browsing_contexts.is_empty() {
            return None;
        }
        // Window named access only searches direct scoped children. A full
        // frame-tree search can rediscover the receiver (for example when a
        // nested frame is named `document`) and recursively materialize it.
        let handles = match parent {
            Some(parent) => self.child_browsing_context_direct_host_handles(parent),
            None => self.top_level_child_browsing_context_handles_in_document_order(),
        };
        handles.into_iter().find(|handle| {
            self.dom_host()
                .node(*handle)
                .is_some_and(|node| node.flags().in_document_tree())
                && self
                    .child_browsing_contexts
                    .get(handle)
                    .is_some_and(|entry| entry.matches_browsing_context_name(key))
        })
    }

    pub(crate) fn child_browsing_context_named_child_handle_for_scope(
        &self,
        parent: OwnerDispatchScope,
        key: &str,
    ) -> Option<DomHandle> {
        if key.is_empty() {
            return None;
        }
        let handles = match parent {
            OwnerDispatchScope::Child(parent) => {
                self.child_browsing_context_direct_host_handles(parent)
            }
            OwnerDispatchScope::Top => {
                self.top_level_child_browsing_context_handles_in_document_order()
            }
            OwnerDispatchScope::LightweightPopup(id) => self
                .window_child_browsing_context_handles_for_document(
                    self.lightweight_popup_document_handle(id)?,
                ),
        };
        let first = handles.into_iter().find(|handle| {
            self.dom_host()
                .node(*handle)
                .is_some_and(|node| node.flags().in_document_tree())
                && self
                    .child_browsing_contexts
                    .get(handle)
                    .is_some_and(|entry| entry.matches_browsing_context_name(key))
        })?;
        // Filter only after selecting the first matching target, so a hidden
        // first match cannot expose a later duplicate. Browsers also expose a
        // cross-origin child when its name is explicitly published by the frame
        // owner; a child-authored window.name alone is not sufficient.
        // https://github.com/whatwg/html/issues/12663
        (self.window_scopes_have_same_origin(parent, OwnerDispatchScope::Child(first))
            || self.dom_host().get_attribute(first, "name").as_deref() == Some(key))
        .then_some(first)
    }

    fn child_browsing_context_handle_by_name_in_document_order_from_document(
        &self,
        key: &str,
        document: DomHandle,
    ) -> Option<DomHandle> {
        if document == self.document_handle() {
            return self.child_browsing_context_handle_by_name(key);
        }
        if !self.child_browsing_context_name_exists(key) {
            return None;
        }
        let mut handles = Vec::new();
        self.collect_child_browsing_context_handles_in_document_order_from_document(
            document,
            &mut handles,
        );
        handles.into_iter().find(|handle| {
            self.child_browsing_contexts
                .get(handle)
                .is_some_and(|entry| entry.matches_browsing_context_name(key))
        })
    }

    pub(crate) fn child_browsing_context_handle_by_name_for_navigation_from_document(
        &self,
        key: &str,
        document: DomHandle,
    ) -> Option<DomHandle> {
        // Navigable lookup searches the current navigable's inclusive subtree.
        // A same-named descendant must not shadow the source frame itself.
        if !key.is_empty()
            && let Some(handle) = self.child_browsing_context_host_for_document_handle(document)
            && self
                .child_browsing_contexts
                .get(&handle)
                .is_some_and(|entry| entry.matches_browsing_context_name(key))
        {
            return Some(handle);
        }
        self.child_browsing_context_handle_by_name_in_document_order_from_document(key, document)
    }

    /// Search the receiver's inclusive subtree, its whole page, then related pages.
    /// Window.name is replaceable, so all name reads use native entries or private slots.
    pub(crate) fn browsing_context_target_by_name_for_navigation(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        name: &str,
        receiver: OwnerDispatchScope,
    ) -> Option<OwnerDispatchScope> {
        if name.is_empty()
            || crate::native_bridge::element::SpecialBrowsingContextTarget::parse(name).is_some()
        {
            return None;
        }
        let root = match receiver {
            OwnerDispatchScope::Child(handle) => self.child_browsing_context_root_scope(handle)?,
            _ => receiver,
        };
        let mut roots = vec![receiver];
        if root != receiver {
            roots.push(root);
        }
        if root != OwnerDispatchScope::Top {
            roots.push(OwnerDispatchScope::Top);
        }
        let mut popup_ids = self
            .lightweight_popup_browsing_contexts
            .keys()
            .copied()
            .collect::<Vec<_>>();
        popup_ids.sort_unstable();
        roots.extend(popup_ids.into_iter().filter_map(|id| {
            let popup = OwnerDispatchScope::LightweightPopup(id);
            (popup != root && self.lightweight_popup_is_open(id)).then_some(popup)
        }));
        for candidate in roots {
            let related_to = (candidate != receiver && candidate != root).then_some(receiver);
            if let Some(target) =
                self.browsing_context_target_in_subtree(scope, name, candidate, related_to)
            {
                return Some(target);
            }
        }
        None
    }

    fn browsing_context_target_in_subtree(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        name: &str,
        root: OwnerDispatchScope,
        related_to: Option<OwnerDispatchScope>,
    ) -> Option<OwnerDispatchScope> {
        let (document, root_window) = match root {
            OwnerDispatchScope::Top => {
                let identity = self.current_registered_window_execution_context_identity(root)?;
                let (_, context) = self.window_execution_context(scope, identity.owner(), root)?;
                (self.document_handle(), Some(context.global(scope)))
            }
            OwnerDispatchScope::Child(handle) => {
                (self.child_browsing_context_document_handle(handle)?, None)
            }
            OwnerDispatchScope::LightweightPopup(id) => {
                if !self.lightweight_popup_is_open(id) {
                    return None;
                }
                (
                    self.lightweight_popup_document_handle(id)?,
                    self.lightweight_popup_window(scope, id),
                )
            }
        };
        let root_name_matches = match root {
            OwnerDispatchScope::Top => {
                !self.browsing_context_is_closed() && self.browsing_context_name().get() == name
            }
            OwnerDispatchScope::LightweightPopup(id) => self
                .lightweight_popup_record(id)
                .is_some_and(|record| record.is_open() && record.name.get() == name),
            OwnerDispatchScope::Child(_) => false,
        };
        if root_window.is_some()
            && root_name_matches
            && related_to.is_none_or(|source| self.browsing_contexts_are_familiar(source, root))
        {
            return Some(root);
        }
        if let Some(source) = related_to {
            let mut handles = Vec::new();
            self.collect_child_browsing_context_handles_in_document_order_from_document(
                document,
                &mut handles,
            );
            return handles.into_iter().find_map(|handle| {
                let target = OwnerDispatchScope::Child(handle);
                (self
                    .child_browsing_contexts
                    .get(&handle)
                    .is_some_and(|entry| entry.matches_browsing_context_name(name))
                    && self.browsing_contexts_are_familiar(source, target))
                .then_some(target)
            });
        }
        self.child_browsing_context_handle_by_name_for_navigation_from_document(name, document)
            .map(OwnerDispatchScope::Child)
    }

    fn browsing_contexts_are_familiar(
        &self,
        source: OwnerDispatchScope,
        mut target: OwnerDispatchScope,
    ) -> bool {
        let source_root = match source {
            OwnerDispatchScope::Child(handle) => self.child_browsing_context_root_scope(handle),
            _ => Some(source),
        };
        let mut visited = HashSet::new();
        while visited.insert(target) {
            if source_root == Some(target) {
                return true;
            }
            let mut ancestor = Some(target);
            while let Some(owner) = ancestor {
                if source == owner || self.window_scopes_have_same_origin(source, owner) {
                    return true;
                }
                ancestor = match owner {
                    OwnerDispatchScope::Child(handle) => self.owner_dispatch_scope_for_node(handle),
                    _ => None,
                };
            }
            // An auxiliary context can be familiar through its opener. Its
            // cross-origin descendants do not inherit that relationship.
            let OwnerDispatchScope::LightweightPopup(id) = target else {
                return false;
            };
            if !self.lightweight_popup_is_open(id) {
                return false;
            }
            let Some(opener) = self.lightweight_popup_opener_endpoint(id) else {
                return false;
            };
            target = opener.dispatch_scope();
        }
        false
    }

    pub(crate) fn child_browsing_context_handle_by_document_handle(
        &self,
        _scope: &mut v8::PinScope<'_, '_>,
        document_handle: DomHandle,
    ) -> Option<DomHandle> {
        self.child_browsing_context_document_handles
            .iter()
            .find_map(|(child_handle, child_document)| {
                (*child_document == document_handle).then_some(*child_handle)
            })
    }

    fn child_browsing_context_name_exists(&self, key: &str) -> bool {
        self.child_browsing_contexts
            .values()
            .any(|entry| entry.matches_browsing_context_name(key))
    }

    pub(crate) fn child_browsing_context_document_handle(
        &self,
        handle: DomHandle,
    ) -> Option<DomHandle> {
        self.child_browsing_context_document_handles
            .get(&handle)
            .copied()
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn current_child_frame_lane_task_owner(
        &self,
        frame: DomHandle,
    ) -> Option<crate::frame_owner_model::FrameLaneTaskOwner> {
        self.frame_owner_store
            .current_child_frame_lane_task_owner(frame)
    }

    pub(crate) fn child_browsing_context_host_for_document_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<DomHandle> {
        self.child_browsing_context_document_handles
            .iter()
            .find_map(|(child_handle, child_document)| {
                (*child_document == document_handle
                    && self.child_browsing_contexts.contains_key(child_handle))
                .then_some(*child_handle)
            })
    }

    pub(crate) fn child_browsing_context_host_is_ancestor_of_document(
        &self,
        ancestor: DomHandle,
        document_handle: DomHandle,
    ) -> bool {
        let mut current_document = Some(document_handle);
        let mut visited_documents = HashSet::new();
        while let Some(document) = current_document {
            if !visited_documents.insert(document) {
                return false;
            }
            let Some(host) = self.child_browsing_context_host_for_document_handle(document) else {
                return false;
            };
            if host == ancestor {
                return true;
            }
            current_document = self.dom_host().node(host).and_then(Node::owner_document);
        }
        false
    }

    pub(crate) fn child_browsing_context_character_set_for_document_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<&str> {
        let child_handle = self.child_browsing_context_host_for_document_handle(document_handle)?;
        if let Some(character_set) = self
            .child_browsing_contexts
            .get(&child_handle)
            .and_then(|entry| entry.cached_snapshot_ref())
            .map(|snapshot| snapshot.character_set.as_str())
        {
            return Some(character_set);
        }
        self.child_current_document_is_initial_empty(child_handle)
            .then_some("UTF-8")
    }

    pub(crate) fn child_browsing_context_referrer_for_document_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<&str> {
        self.child_browsing_context_host_for_document_handle(document_handle)
            .and_then(|child_handle| self.child_browsing_contexts.get(&child_handle))
            .map(|entry| entry.document_referrer())
    }

    pub(crate) fn child_browsing_context_referrer_policy_for_document_handle(
        &self,
        document_handle: DomHandle,
    ) -> Option<&str> {
        self.child_browsing_context_host_for_document_handle(document_handle)
            .and_then(|child_handle| self.child_browsing_contexts.get(&child_handle))
            .and_then(|entry| entry.document_referrer_policy())
    }

    pub(crate) fn child_browsing_context_policy_container_snapshot(
        &self,
        handle: DomHandle,
    ) -> Option<crate::document_runtime::DocumentPolicyContainer> {
        self.child_browsing_contexts
            .get(&handle)
            .map(|entry| entry.document_policy_container_snapshot())
    }

    pub(crate) fn child_browsing_context_parent_frame_id(
        &self,
        handle: DomHandle,
    ) -> Option<String> {
        let owner_document = self
            .dom_host()
            .node(handle)
            .and_then(crate::dom::native::Node::owner_document)?;
        if owner_document == self.document_handle() {
            return self
                .frame_owner_store
                .current_main_owner_snapshot()
                .map(|snapshot| snapshot.frame_id.0);
        }
        self.child_browsing_context_document_handles
            .iter()
            .find_map(|(child_handle, document_handle)| {
                (*document_handle == owner_document)
                    .then(|| self.child_browsing_contexts.get(child_handle))
                    .flatten()
                    .map(|entry| entry.frame_id().to_owned())
            })
    }

    pub(in crate::native_bridge::context_host) fn clear_child_browsing_context_pending_document_load_if_matches(
        &mut self,
        handle: DomHandle,
        load_id: u64,
    ) {
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle)
            && entry.pending_document_load_matches(load_id)
        {
            entry.clear_pending_document_load();
        }
    }

    pub(in crate::native_bridge::context_host) fn set_child_browsing_context_pending_navigation(
        &mut self,
        handle: DomHandle,
        pending_navigation: PendingChildFrameNavigation,
        reflects_window_state: bool,
        initiator: Option<super::super::OwnerDispatchScope>,
    ) -> Option<crate::frame_owner_model::FrameDocumentNavigationLoadBinding> {
        if !self.child_browsing_contexts.contains_key(&handle) {
            return None;
        };
        let request_initiator = pending_navigation
            .request_initiator
            .clone()
            .or_else(|| initiator.and_then(|source| self.navigation_initiator_for_owner(source)));
        let source_policy = pending_navigation.source_policy.clone().or_else(|| {
            let url = Self::child_browsing_context_bootstrap_url(&pending_navigation.bootstrap)?;
            request_initiator.as_ref()?.document_policy(&url)
        });
        let pending_navigation = pending_navigation
            .with_source_policy(source_policy)
            .with_request_initiator(request_initiator);
        self.cancel_planned_form_navigation_for_url(
            super::super::OwnerDispatchScope::Child(handle),
            Self::child_browsing_context_bootstrap_url(&pending_navigation.bootstrap).as_ref(),
        );
        self.abort_child_document_parser_for_navigation(handle);
        let ancestor_origins_referrer_policy =
            self.child_ancestor_origins_referrer_policy_from_owner_attribute(handle);
        let permissions_policy = self.child_browsing_context_permissions_policy_for_navigation(
            handle,
            &pending_navigation.bootstrap,
        );
        let Some(navigation) = self.replace_child_navigation_load(handle) else {
            tracing::warn!(
                ?handle,
                "refusing child navigation without a current document lifecycle owner"
            );
            return None;
        };
        let javascript_initiator_origin = match &pending_navigation.bootstrap {
            ChildBrowsingContextBootstrap::Url(url) if url.scheme() == "javascript" => {
                initiator.and_then(|source| self.window_access_origin_for_dispatch_scope(source))
            }
            _ => None,
        };
        let entry = self.child_browsing_contexts.get_mut(&handle)?;
        entry.set_document_permissions_policy(permissions_policy);
        entry.set_ancestor_origins_referrer_policy_snapshot(ancestor_origins_referrer_policy);
        entry.set_pending_navigation(
            pending_navigation,
            reflects_window_state,
            javascript_initiator_origin,
        );
        self.note_child_frame_load_started_for_parent(handle);
        Some(navigation)
    }

    pub(crate) fn child_frame_attribute_bootstrap_url(&self, handle: DomHandle) -> Option<Url> {
        let entry = self.child_browsing_contexts.get(&handle)?;
        Self::child_browsing_context_bootstrap_url(entry.attribute_bootstrap())
    }

    pub(in crate::native_bridge::context_host) fn clear_child_browsing_context_pending_navigation(
        &mut self,
        handle: DomHandle,
    ) -> bool {
        let Some(entry) = self.child_browsing_contexts.get_mut(&handle) else {
            return false;
        };
        entry.clear_pending_navigation();
        true
    }

    pub(crate) fn child_browsing_context_is_live(&self, handle: DomHandle) -> bool {
        self.child_browsing_contexts.contains_key(&handle)
            && self.child_browsing_context_host_is_active(handle)
    }

    pub(crate) fn bind_child_default_execution_context_id(
        &mut self,
        handle: DomHandle,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
        execution_context_id: i64,
    ) -> Option<FrameRealmId> {
        let realm_id = self.frame_owner_store.bind_child_realm_inspector_context(
            handle,
            owner,
            execution_context_id,
        )?;
        self.child_window_proxy_records
            .set_default_execution_context_id(handle, execution_context_id);
        Some(realm_id)
    }

    pub(crate) fn complete_child_default_realm_materialization(
        &mut self,
        handle: DomHandle,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
        realm_id: FrameRealmId,
    ) -> bool {
        self.frame_owner_store
            .complete_child_realm_materialization(handle, owner, realm_id)
    }

    #[cfg(test)]
    pub(crate) fn clear_child_default_execution_context_id(&mut self, handle: DomHandle) {
        self.child_window_proxy_records
            .clear_default_execution_context_id(handle);
        self.frame_owner_store.clear_child_realm(handle);
    }

    pub(crate) fn clear_child_default_execution_context_if_matches(
        &mut self,
        handle: DomHandle,
        expected_realm_id: FrameRealmId,
        expected_execution_context_id: i64,
    ) {
        self.child_window_proxy_records
            .clear_default_execution_context_id_if_matches(handle, expected_execution_context_id);
        self.frame_owner_store
            .clear_child_realm_if_matches(handle, expected_realm_id);
    }

    pub(crate) fn child_default_execution_context_id(&self, handle: DomHandle) -> Option<i64> {
        self.child_window_proxy_records
            .default_execution_context_id(handle)
    }

    pub(crate) fn frame_owner_frame_id_for_child_handle(
        &self,
        handle: DomHandle,
    ) -> Option<FrameId> {
        self.frame_owner_store
            .frame_id_for_child_handle(handle)
            .cloned()
    }

    pub(crate) fn frame_owner_current_child_snapshot(
        &self,
        handle: DomHandle,
    ) -> Option<ChildFrameOwnerSnapshot> {
        self.frame_owner_store.current_child_owner_snapshot(handle)
    }

    pub(crate) fn frame_owner_current_child_snapshot_for_realm(
        &self,
        realm_id: FrameRealmId,
    ) -> Option<ChildFrameOwnerSnapshot> {
        self.frame_owner_store
            .current_child_owner_snapshot_for_realm(realm_id)
    }

    pub(crate) fn frame_owner_current_realm_id_for_script_job(
        &self,
        job: &FrameScriptJob,
    ) -> Option<FrameRealmId> {
        self.frame_owner_store
            .current_realm_id_for_frame_script_job(job)
    }

    pub(crate) fn frame_owner_child_handle_for_script_job(
        &self,
        job: &FrameScriptJob,
    ) -> Option<DomHandle> {
        self.frame_owner_store
            .child_handle_for_frame_script_job(job)
    }

    pub(crate) fn frame_owner_child_source_script_job(
        &self,
        handle: DomHandle,
        kind: FrameScriptJobKind,
        source: String,
    ) -> Option<FrameScriptJob> {
        self.frame_owner_store
            .child_source_script_job(handle, kind, source)
    }

    pub(crate) fn frame_owner_child_parser_classic_script_job(
        &self,
        handle: DomHandle,
        current_script: Option<DomHandle>,
        source: String,
    ) -> Option<FrameScriptJob> {
        self.frame_owner_store
            .child_parser_classic_script_job(handle, current_script, source)
    }

    #[cfg(test)]
    pub(crate) fn frame_owner_child_function_constructor_script_job(
        &self,
        handle: DomHandle,
        parameters: Vec<String>,
        body: String,
    ) -> Option<FrameScriptJob> {
        self.frame_owner_store
            .child_function_constructor_script_job(handle, parameters, body)
    }
}
