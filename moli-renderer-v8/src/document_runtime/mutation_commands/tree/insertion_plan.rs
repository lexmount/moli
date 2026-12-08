use super::super::selectedcontent::OptionOwnerSelection;
use super::{
    adoption::TreeAdoptionPlan,
    custom_element_lifecycle::DisabledFieldsetLegend,
    focus::TreeFocusRemovalPlan,
    live_ranges::LiveRangePreInsertPlan,
    node_iterators::NodeIteratorRemovalPlan,
    policy::TreeMutationSideEffectSource,
    resources::{ImageRelevantMutationPlan, InsertionSubtreePlan},
};
use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    native_bridge::PageScriptHost,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::document_runtime::mutation_commands) enum TreeInsertionPostConnectionStep {
    Script(DomHandle),
    ChildFrame(DomHandle),
    MetaElement(DomHandle),
    SelectedContent {
        handle: DomHandle,
        previous_select: Option<DomHandle>,
    },
    OptionElement {
        handle: DomHandle,
        previous_select: Option<DomHandle>,
    },
}

impl TreeInsertionPostConnectionStep {
    pub(in crate::document_runtime::mutation_commands) fn handle(self) -> DomHandle {
        match self {
            Self::Script(handle)
            | Self::ChildFrame(handle)
            | Self::MetaElement(handle)
            | Self::SelectedContent { handle, .. }
            | Self::OptionElement { handle, .. } => handle,
        }
    }
}

pub(in crate::document_runtime::mutation_commands) struct TreeInsertionPlan<'a> {
    pub(in crate::document_runtime::mutation_commands) parent: DomHandle,
    pub(super) insertion_roots: &'a [DomHandle],
    pub(super) lifecycle_connected_roots_before_insert: Vec<DomHandle>,
    pub(super) disabled_fieldset_legends: Vec<DisabledFieldsetLegend>,
    pub(super) adoption: TreeAdoptionPlan,
    pub(super) focus_removal: TreeFocusRemovalPlan,
    pub(super) live_range_plan: Option<LiveRangePreInsertPlan>,
    pub(super) node_iterator_plan: Vec<NodeIteratorRemovalPlan>,
    pub(super) subtree_plan: InsertionSubtreePlan,
    pub(super) image_relevant_mutation_plan: ImageRelevantMutationPlan,
    pub(super) option_selectedness_before_insert: Option<Vec<(DomHandle, bool)>>,
    pub(in crate::document_runtime::mutation_commands) option_owner_selections:
        Vec<OptionOwnerSelection>,
    pub(in crate::document_runtime::mutation_commands) cleared_select_before_insert:
        Option<DomHandle>,
    pub(super) source_elements: Vec<DomHandle>,
    pub(in crate::document_runtime::mutation_commands) post_connection_steps:
        Vec<TreeInsertionPostConnectionStep>,
}

#[derive(Clone, Copy)]
pub(super) enum TreeInsertionSelectednessPolicy {
    Skip,
    CaptureAndRestore,
}

pub(super) struct TreeInsertionPlanOptions {
    reference_child: Option<DomHandle>,
    selectedness_policy: TreeInsertionSelectednessPolicy,
    state_preserving_move: bool,
}

impl TreeInsertionPlan<'_> {
    pub(super) fn was_lifecycle_connected_before_insert(&self) -> bool {
        !self.lifecycle_connected_roots_before_insert.is_empty()
    }
    pub(in crate::document_runtime::mutation_commands) fn requires_interleaved_post_connection_steps(
        &self,
    ) -> bool {
        self.post_connection_steps
            .iter()
            .any(|step| !matches!(step, TreeInsertionPostConnectionStep::Script(_)))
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
        selectedness_policy: TreeInsertionSelectednessPolicy,
    ) -> Self {
        Self {
            reference_child,
            selectedness_policy,
            state_preserving_move: false,
        }
    }

    pub(super) fn move_before(reference_child: Option<DomHandle>) -> Self {
        Self {
            reference_child,
            selectedness_policy: TreeInsertionSelectednessPolicy::Skip,
            state_preserving_move: true,
        }
    }
}

impl DocumentRuntime {
    pub(super) fn tree_insertion_plan<'a>(
        &mut self,
        parent: DomHandle,
        insertion_roots: &'a [DomHandle],
        host_ptr: *mut PageScriptHost,
        source: TreeMutationSideEffectSource,
        options: TreeInsertionPlanOptions,
    ) -> TreeInsertionPlan<'a> {
        let live_range_plan = if unsafe { &mut *host_ptr }
            .needs_live_tree_boundary_updates(insertion_roots.iter().copied())
        {
            Some(self.live_range_pre_insert_plan(
                parent,
                insertion_roots,
                options.reference_child,
                options.state_preserving_move,
            ))
        } else {
            None
        };
        let reference_child = options.reference_child;
        let node_iterator_plan = if unsafe { &*host_ptr }.node_iterators_is_empty() {
            Vec::new()
        } else {
            self.node_iterator_pre_insert_remove_plan(insertion_roots, reference_child)
        };
        let subtree_plan = self.insertion_subtree_plan(insertion_roots);
        let image_relevant_mutation_plan = if subtree_plan.may_have_image_relevant_picture_source {
            self.image_relevant_mutation_plan_before_insert(parent, insertion_roots)
        } else {
            Default::default()
        };
        let option_selectedness_before_insert = (options.selectedness_policy.captures()
            && subtree_plan.may_have_options)
            .then(|| self.option_selectedness_before_insert(insertion_roots));
        let option_owner_selections = if subtree_plan.may_have_options {
            self.option_owner_selections_in_subtrees(insertion_roots)
        } else {
            Vec::new()
        };
        let cleared_select_before_insert = if subtree_plan.may_have_options {
            self.dom_host.ancestor_select_with_explicit_none(parent)
        } else {
            None
        };
        let (source_elements, post_connection_steps) = self.tree_insertion_steps(insertion_roots);
        let adoption =
            self.tree_adoption_plan_before_insert(host_ptr, insertion_roots, parent, source);
        let lifecycle_connected_roots_before_insert: Vec<DomHandle> = insertion_roots
            .iter()
            .copied()
            .filter(|handle| self.is_custom_element_lifecycle_connected(*handle))
            .collect();
        let focus_removal = self.tree_focus_removal_plan(host_ptr, insertion_roots);
        let disabled_fieldset_legends =
            self.disabled_fieldset_legends_before_insert(host_ptr, parent, insertion_roots);
        TreeInsertionPlan {
            parent,
            insertion_roots,
            lifecycle_connected_roots_before_insert,
            disabled_fieldset_legends,
            adoption,
            focus_removal,
            live_range_plan,
            node_iterator_plan,
            subtree_plan,
            image_relevant_mutation_plan,
            option_selectedness_before_insert,
            option_owner_selections,
            cleared_select_before_insert,
            source_elements,
            post_connection_steps,
        }
    }

    fn tree_insertion_steps(
        &self,
        roots: &[DomHandle],
    ) -> (Vec<DomHandle>, Vec<TreeInsertionPostConnectionStep>) {
        let mut stack = roots.iter().rev().copied().collect::<Vec<_>>();
        let mut source_elements = Vec::new();
        let mut post_connection_steps = Vec::new();
        while let Some(handle) = stack.pop() {
            let Some(node) = self.dom_host.node(handle) else {
                continue;
            };
            if node.is_script_element() {
                post_connection_steps.push(TreeInsertionPostConnectionStep::Script(handle));
            } else if let Some(element) = node.as_element() {
                if element.is_html_element("source") {
                    source_elements.push(handle);
                } else if element.is_html_element("iframe") || element.is_html_element("frame") {
                    post_connection_steps.push(TreeInsertionPostConnectionStep::ChildFrame(handle));
                } else if element.is_html_element("meta") {
                    post_connection_steps
                        .push(TreeInsertionPostConnectionStep::MetaElement(handle));
                } else if element.is_html_element("selectedcontent") {
                    post_connection_steps.push(TreeInsertionPostConnectionStep::SelectedContent {
                        handle,
                        previous_select: self
                            .dom_host
                            .selectedcontent_nearest_ancestor_select(handle),
                    });
                } else if element.is_html_option() {
                    post_connection_steps.push(TreeInsertionPostConnectionStep::OptionElement {
                        handle,
                        previous_select: self.dom_host.option_nearest_ancestor_select(handle),
                    });
                }
            }

            stack.extend(self.dom_host.child_handles_reversed(handle));
            if let Some(shadow_root) = self.dom_host.shadow_root_handle(handle) {
                stack.push(shadow_root);
            }
        }
        (source_elements, post_connection_steps)
    }
}
