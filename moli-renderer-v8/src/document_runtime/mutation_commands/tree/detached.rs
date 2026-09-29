use super::insertion_plan::TreeInsertionPlan;
use super::policy::{TreeMutationSourceProfile, TreeNoncePolicy, TreeReactionDispatchPolicy};
use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    mutation_coordinator::ConnectedScriptMutationPolicy,
    native_bridge::PageScriptHost,
};

impl DocumentRuntime {
    /// The parser has already linked these roots in a new document. Run the
    /// usual insertion follow-ups once, without moving any nodes or generating
    /// mutations. Nothing was adopted and no ranges or iterators can exist yet.
    pub(crate) fn finish_inert_document_parse(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        document: DomHandle,
        roots: &[DomHandle],
    ) {
        let plan = TreeInsertionPlan {
            parent: document,
            insertion_roots: roots,
            inserting_fragment_children: false,
            lifecycle_connected_roots_before_insert: Vec::new(),
            adoption: Default::default(),
            focus_reset_handle_before_insert: None,
            live_range_plan: None,
            node_iterator_plan: Vec::new(),
            subtree_plan: self.insertion_subtree_plan(roots),
            image_relevant_mutation_plan: Default::default(),
            media_relevant_mutation_plan: Default::default(),
            option_selectedness_before_insert: None,
            post_connection_steps: Vec::new(),
        };
        if !plan.subtree_plan.details.is_empty() {
            crate::native_bridge::element::queue_parser_details_toggle_events_in_subtrees(
                scope, host_ptr, roots,
            );
        }
        self.initialize_inert_document_style_policy(host_ptr, document, roots);
        self.dispatch_tree_insertion_side_effects_after_change(
            scope,
            host_ptr,
            &plan,
            TreeMutationSourceProfile::js_dom_api(),
        );
    }

    pub(crate) fn insert_detached_native_child(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
    ) -> bool {
        self.insert_detached_native_child_with_reaction_policy(
            scope,
            host_ptr,
            parent,
            child,
            reference_child,
            TreeReactionDispatchPolicy::DispatchNow,
        )
    }

    pub(crate) fn insert_detached_native_child_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
    ) -> bool {
        self.insert_detached_native_child_with_reaction_policy(
            scope,
            host_ptr,
            parent,
            child,
            reference_child,
            TreeReactionDispatchPolicy::AppendToCurrentQueue,
        )
    }

    fn insert_detached_native_child_with_reaction_policy(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
        reaction_policy: TreeReactionDispatchPolicy,
    ) -> bool {
        self.insert_detached_native_child_with_source_profile(
            scope,
            host_ptr,
            parent,
            child,
            reference_child,
            TreeMutationSourceProfile::js_dom_api_with(
                reaction_policy,
                TreeNoncePolicy::HideInsertedContentAttributes,
            ),
        )
    }

    pub(super) fn insert_detached_native_child_with_source_profile(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
        reference_child: Option<DomHandle>,
        source_profile: TreeMutationSourceProfile,
    ) -> bool {
        self.insert_before_with_nonce_handling(
            scope,
            host_ptr,
            parent,
            child,
            reference_child,
            true,
            false,
            ConnectedScriptMutationPolicy::DeferToOwner,
            source_profile,
        )
    }

    pub(crate) fn replace_detached_native_child_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        new_child: DomHandle,
        old_child: DomHandle,
    ) -> bool {
        let insertion_roots = self
            .fragment_insertion_children(new_child)
            .unwrap_or_else(|| vec![new_child]);
        let changed = self.replace_child_with_reaction_policy(
            scope,
            host_ptr,
            parent,
            new_child,
            old_child,
            TreeReactionDispatchPolicy::AppendToCurrentQueue,
            ConnectedScriptMutationPolicy::DeferToOwner,
        );
        if changed {
            self.dispatch_detached_native_iframe_load_after_insert(
                scope,
                host_ptr,
                &insertion_roots,
            );
        }
        changed
    }

    pub(crate) fn remove_detached_native_child(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
    ) -> bool {
        self.remove_child(scope, host_ptr, parent, child)
    }

    pub(crate) fn remove_detached_native_child_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
    ) -> bool {
        self.remove_child_with_source_profile(
            scope,
            host_ptr,
            parent,
            child,
            TreeMutationSourceProfile::js_dom_api_appending_to_current_reaction_queue(),
        )
    }
}
