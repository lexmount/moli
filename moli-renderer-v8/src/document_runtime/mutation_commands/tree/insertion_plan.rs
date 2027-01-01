use super::{
    adoption::TreeAdoptionPlan,
    live_ranges::LiveRangePreInsertPlan,
    node_iterators::NodeIteratorRemovalPlan,
    resources::{ImageRelevantMutationPlan, InsertionSubtreePlan, MediaRelevantMutationPlan},
};
use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    native_bridge::PageScriptHost,
};

pub(super) struct TreeInsertionPlan<'a> {
    // Set only for structural commits with no script between planning and
    // insertion. Post-insertion reactions can still mutate any of the roots.
    committed_version: Option<u64>,
    pub(super) parent: DomHandle,
    pub(super) insertion_roots: &'a [DomHandle],
    pub(super) inserting_fragment_children: bool,
    pub(super) state_preserving_move: bool,
    // The DOM attributes are hidden before script entry. Reactions retain
    // only the old values until connected callbacks have been enqueued.
    pub(super) hidden_nonces: Vec<(DomHandle, String)>,
    pub(super) lifecycle_connected_roots_before_insert: smallvec::SmallVec<[DomHandle; 2]>,
    pub(super) adoption: TreeAdoptionPlan,
    pub(super) focus_reset_handle_before_insert: Option<DomHandle>,
    pub(super) live_range_plan: Option<LiveRangePreInsertPlan<'a>>,
    pub(super) node_iterator_plan: Vec<NodeIteratorRemovalPlan>,
    pub(super) subtree_plan: InsertionSubtreePlan,
    pub(super) image_relevant_mutation_plan: ImageRelevantMutationPlan,
    pub(super) media_relevant_mutation_plan: MediaRelevantMutationPlan,
    pub(super) option_selectedness_before_insert: Option<Vec<(DomHandle, bool)>>,
}

#[derive(Clone, Copy)]
enum TreeInsertionLiveRangeMode {
    Insert { reference_child: Option<DomHandle> },
    Replace { old_child: DomHandle },
}

#[derive(Clone, Copy)]
pub(super) enum TreeInsertionSelectednessPolicy {
    Skip,
    CaptureAndRestore,
}

pub(super) struct TreeInsertionPlanOptions {
    live_range_mode: TreeInsertionLiveRangeMode,
    fragment: Option<DomHandle>,
    selectedness_policy: TreeInsertionSelectednessPolicy,
}

impl TreeInsertionPlan<'_> {
    pub(super) fn was_lifecycle_connected_before_insert(&self) -> bool {
        !self.lifecycle_connected_roots_before_insert.is_empty()
    }

    pub(super) fn note_commit_without_debugger(&mut self, dom_version: u64) {
        // Moving a connected node can run focus handlers before the commit.
        if !self.was_lifecycle_connected_before_insert() && dom_version != u64::MAX {
            self.committed_version = Some(dom_version);
        }
    }

    pub(super) fn subtree_plan_is_current(&self, dom_version: u64) -> bool {
        self.committed_version == Some(dom_version)
    }
}

impl TreeInsertionLiveRangeMode {
    fn reference_child(self) -> Option<DomHandle> {
        match self {
            Self::Insert { reference_child } => reference_child,
            Self::Replace { old_child } => Some(old_child),
        }
    }
}

impl TreeInsertionSelectednessPolicy {
    fn captures(self) -> bool {
        matches!(self, Self::CaptureAndRestore)
    }
}

impl TreeInsertionPlanOptions {
    pub(super) fn insert(
        reference_child: Option<DomHandle>,
        fragment: Option<DomHandle>,
        selectedness_policy: TreeInsertionSelectednessPolicy,
    ) -> Self {
        Self {
            live_range_mode: TreeInsertionLiveRangeMode::Insert { reference_child },
            fragment,
            selectedness_policy,
        }
    }

    pub(super) fn replacement(old_child: DomHandle, fragment: Option<DomHandle>) -> Self {
        Self {
            live_range_mode: TreeInsertionLiveRangeMode::Replace { old_child },
            fragment,
            selectedness_policy: TreeInsertionSelectednessPolicy::CaptureAndRestore,
        }
    }
}

impl DocumentRuntime {
    /// The parser has already attached the roots to an unpublished document.
    /// Only the post-insertion subtree work remains.
    pub(super) fn inert_document_insertion_plan<'a>(
        &self,
        document: DomHandle,
        roots: &'a [DomHandle],
    ) -> TreeInsertionPlan<'a> {
        TreeInsertionPlan {
            committed_version: None,
            parent: document,
            insertion_roots: roots,
            inserting_fragment_children: false,
            state_preserving_move: false,
            hidden_nonces: Vec::new(),
            lifecycle_connected_roots_before_insert: smallvec::SmallVec::new(),
            adoption: Default::default(),
            focus_reset_handle_before_insert: None,
            live_range_plan: None,
            node_iterator_plan: Vec::new(),
            subtree_plan: self.insertion_subtree_plan(roots),
            image_relevant_mutation_plan: Default::default(),
            media_relevant_mutation_plan: Default::default(),
            option_selectedness_before_insert: None,
        }
    }

    pub(super) fn tree_insertion_plan<'a>(
        &mut self,
        parent: DomHandle,
        insertion_roots: &'a [DomHandle],
        host_ptr: *mut PageScriptHost,
        options: TreeInsertionPlanOptions,
    ) -> TreeInsertionPlan<'a> {
        let live_range_plan = if unsafe { &mut *host_ptr }.live_ranges_is_empty() {
            None
        } else {
            let replaced = match options.live_range_mode {
                TreeInsertionLiveRangeMode::Insert { .. } => None,
                TreeInsertionLiveRangeMode::Replace { old_child } => Some(old_child),
            };
            Some(self.live_range_pre_insert_plan(insertion_roots, options.fragment, replaced))
        };
        let reference_child = options.live_range_mode.reference_child();
        let node_iterator_plan = if unsafe { &*host_ptr }.node_iterators_is_empty() {
            Vec::new()
        } else {
            self.node_iterator_pre_insert_remove_plan(insertion_roots, reference_child)
        };
        let subtree_plan = if let Some(fragment) = options.fragment
            && !self.dom_host.has_shadow_roots()
            && let Some(children) = self.dom_host.dom().parsed_fragment_children(fragment)
        {
            InsertionSubtreePlan::from_parser_fragment(children)
        } else {
            self.insertion_subtree_plan(insertion_roots)
        };
        let image_relevant_mutation_plan = if subtree_plan.may_have_image_relevant_picture_source {
            self.image_relevant_mutation_plan_before_insert(parent, insertion_roots)
        } else {
            Default::default()
        };
        let media_relevant_mutation_plan = if subtree_plan.may_have_media_sources {
            self.media_relevant_mutation_plan_before_insert(parent, insertion_roots)
        } else {
            Default::default()
        };
        let option_selectedness_before_insert = (options.selectedness_policy.captures()
            && subtree_plan.may_have_options)
            .then(|| self.option_selectedness_before_insert(insertion_roots));
        let adoption = self.tree_adoption_plan_before_insert(host_ptr, insertion_roots, parent);
        // A DocumentFragment outside the shadow tree is a disconnected root.
        // Its children all share that state before the splice.
        let lifecycle_connected_roots_before_insert = if options.fragment.is_some() {
            smallvec::SmallVec::new()
        } else {
            insertion_roots
                .iter()
                .copied()
                .filter(|handle| self.is_custom_element_lifecycle_connected(*handle))
                .collect()
        };
        let focus_reset_handle_before_insert = self.focus_reset_handle_before_tree_change(
            insertion_roots,
            &lifecycle_connected_roots_before_insert,
        );
        TreeInsertionPlan {
            committed_version: None,
            state_preserving_move: false,
            hidden_nonces: Vec::new(),
            parent,
            insertion_roots,
            inserting_fragment_children: options.fragment.is_some(),
            lifecycle_connected_roots_before_insert,
            adoption,
            focus_reset_handle_before_insert,
            live_range_plan,
            node_iterator_plan,
            subtree_plan,
            image_relevant_mutation_plan,
            media_relevant_mutation_plan,
            option_selectedness_before_insert,
        }
    }
}
