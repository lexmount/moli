use std::{sync::Arc, time::Instant};

use dom::ElementState as StyloElementState;
use tracing::debug;

use crate::style_engine;
use moli_dom::native::{DomAttributeMutation, DomStringValue, Element, Node, NodeType};
use moli_selector::stylo_heading_descendants;
use smallvec::SmallVec;

use super::*;

mod details;
mod scriptless_parser;
mod selectedcontent;
mod tree;

#[cfg(test)]
pub(crate) use tree::ParserPostStepRuntimeWorkForTest;
pub(super) use tree::{ParserPostStepRuntimeWork, TreeAdoptionPlan};

// Imperative DOM command façade for already-materialized nodes. Text, attribute, and element-state
// commands remain here; structural append/insert/remove/replace plus their parser/runtime followups
// live under `tree/`, split by the owner of each preflight/apply invariant. HTML-string insertion
// remains in `document_write.rs` because it has separate parser and script-start semantics.
fn retained_old_state_for_handle(
    states: &[(DomHandle, StyloElementState)],
    handle: DomHandle,
) -> Option<StyloElementState> {
    states
        .iter()
        .find_map(|(candidate, state)| (*candidate == handle).then_some(*state))
}

#[derive(Clone, Copy)]
enum AttributeChangedReactionPolicy {
    DispatchNow,
    EnqueueInCurrentQueue,
}

enum NamespacedAttributeWrite<'a> {
    Text(&'a str),
    Utf16(&'a str, Vec<u16>, bool),
    Svg(moli_dom::native::SvgBaseValueWrite<'a>),
}

#[derive(Clone, Copy)]
struct AttributeChangeOptions {
    reaction_policy: AttributeChangedReactionPolicy,
    command_source: Option<DomHandle>,
}

impl From<AttributeChangedReactionPolicy> for AttributeChangeOptions {
    fn from(reaction_policy: AttributeChangedReactionPolicy) -> Self {
        Self {
            reaction_policy,
            command_source: None,
        }
    }
}

#[derive(Clone, Copy)]
enum TextContentReactionPolicy {
    DispatchNow,
    AppendToCurrentQueue,
}

struct TreeInsertionEffects {
    effects: DomMutationEffects,
    prepublished_removals: Vec<devtools_mutations::DevToolsDomPrepublishedRemoval>,
}

impl DocumentRuntime {
    fn additional_attribute_changes(
        effects: &DomMutationEffects,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) -> Vec<DomAttributeMutation> {
        effects
            .style()
            .attribute_mutations()
            .iter()
            .filter(|mutation| {
                mutation.target() != handle
                    || mutation.namespace() != namespace
                    || mutation.local_name() != local_name
            })
            .cloned()
            .collect()
    }

    fn dispatch_additional_attribute_changed_reactions(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        changes: &[DomAttributeMutation],
        reaction_policy: AttributeChangedReactionPolicy,
    ) {
        for change in changes {
            self.apply_attribute_changed_reaction_policy(
                scope,
                host_ptr,
                change.target(),
                change.local_name(),
                change.namespace(),
                change.shared_old_value(),
                change.shared_new_value(),
                reaction_policy,
            );
        }
    }

    fn tree_insertion_effects_for_roots(
        &mut self,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
        insertion_roots: &[DomHandle],
        reference_child: Option<DomHandle>,
        is_atomic_move: bool,
    ) -> Option<TreeInsertionEffects> {
        let host = unsafe { &mut *host_ptr };
        let is_fragment = self
            .dom_host
            .node(child)
            .is_some_and(Node::is_document_fragment);
        if !host.has_dom_debugger_dom_breakpoints() && !is_fragment {
            return None;
        }

        // Blink's API insertion algorithm removes every target from its old
        // parent before the single WillInsertDOMNode probe. Keep the low-level
        // tree commits on those same sides of the synchronous debugger pauses,
        // while retaining the existing combined-effects fast path when no DOM
        // breakpoint is installed.
        if insertion_roots.is_empty() {
            return Some(TreeInsertionEffects {
                effects: self.insert_before_effects_in_structural_scope_with_state_preservation(
                    parent,
                    child,
                    reference_child,
                    is_atomic_move,
                ),
                prepublished_removals: Vec::new(),
            });
        }

        let lifecycle_connected_before = insertion_roots
            .iter()
            .copied()
            .filter(|root| {
                self.dom_host.is_connected(*root)
                    || crate::custom_elements::is_shadow_including_rooted_in_document(
                        &self.dom_host,
                        *root,
                    )
            })
            .collect::<Vec<_>>();
        let mut effects = DomMutationEffects::default();
        let mut prepublished_removals = Vec::new();
        if !self.remove_tree_insertion_roots_with_dom_debugger(
            host_ptr,
            insertion_roots,
            &mut effects,
            &mut prepublished_removals,
            is_atomic_move,
        ) {
            return Some(TreeInsertionEffects {
                effects,
                prepublished_removals,
            });
        }

        unsafe { &mut *host_ptr }.break_on_dom_debugger_will_insert_dom_node(parent);
        for &root in insertion_roots {
            let inserted = self.insert_before_effects_in_structural_scope_with_state_preservation(
                parent,
                root,
                reference_child,
                is_atomic_move,
            );
            if !inserted.did_change() {
                return Some(TreeInsertionEffects {
                    effects,
                    prepublished_removals,
                });
            }
            effects.merge(inserted);
        }

        self.finish_split_tree_insertion_effects(
            parent,
            child,
            insertion_roots,
            &lifecycle_connected_before,
            &mut effects,
        );
        Some(TreeInsertionEffects {
            effects,
            prepublished_removals,
        })
    }

    fn remove_tree_insertion_roots_with_dom_debugger(
        &mut self,
        host_ptr: *mut PageScriptHost,
        insertion_roots: &[DomHandle],
        effects: &mut DomMutationEffects,
        prepublished_removals: &mut Vec<devtools_mutations::DevToolsDomPrepublishedRemoval>,
        is_atomic_move: bool,
    ) -> bool {
        for &root in insertion_roots {
            let Some(old_parent) = self.dom_host.parent_node(root) else {
                continue;
            };
            prepublished_removals
                .extend(unsafe { &mut *host_ptr }.break_on_dom_debugger_will_remove_dom_node(root));
            let mut removed = self
                .remove_child_effects_in_structural_scope_with_state_preservation(
                    old_parent,
                    root,
                    is_atomic_move,
                );
            if !removed.did_change() {
                return false;
            }
            unsafe { &mut *host_ptr }.note_focus_state_changes(&removed.take_focus_state_changes());
            effects.merge(removed);
        }
        true
    }

    fn finish_split_tree_insertion_effects(
        &self,
        parent: DomHandle,
        child: DomHandle,
        insertion_roots: &[DomHandle],
        lifecycle_connected_before: &[DomHandle],
        effects: &mut DomMutationEffects,
    ) {
        let intermediate_disconnections = insertion_roots
            .iter()
            .copied()
            .filter(|root| {
                !lifecycle_connected_before.contains(root)
                    || self.dom_host.is_connected(*root)
                    || crate::custom_elements::is_shadow_including_rooted_in_document(
                        &self.dom_host,
                        *root,
                    )
            })
            .collect::<Vec<_>>();
        effects.suppress_intermediate_disconnections(&intermediate_disconnections);

        if !self
            .dom_host
            .node(child)
            .is_some_and(Node::is_document_fragment)
        {
            return;
        }
        effects.coalesce_child_list_removals(child, insertion_roots);
        let previous_sibling = insertion_roots
            .first()
            .and_then(|root| self.dom_host.node(*root).and_then(Node::prev_sibling));
        let next_sibling = insertion_roots
            .last()
            .and_then(|root| self.dom_host.node(*root).and_then(Node::next_sibling));
        effects.coalesce_child_list_additions(
            parent,
            insertion_roots,
            previous_sibling,
            next_sibling,
        );
    }

    fn break_on_dom_debugger_before_tree_removal(
        &self,
        host_ptr: *mut PageScriptHost,
        parent: DomHandle,
        child: DomHandle,
    ) -> Vec<devtools_mutations::DevToolsDomPrepublishedRemoval> {
        if self.dom_host.parent_node(child) != Some(parent) {
            return Vec::new();
        }
        let host = unsafe { &mut *host_ptr };
        if host.has_dom_debugger_dom_breakpoints() {
            return host.break_on_dom_debugger_will_remove_dom_node(child);
        }
        Vec::new()
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_builtin_element_attribute_change(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
        old_value: Option<&str>,
        new_value: Option<&str>,
        options: AttributeChangeOptions,
    ) {
        #[cfg(feature = "devtools")]
        if namespace.is_none_or(str::is_empty)
            && (local_name.eq_ignore_ascii_case("type")
                || local_name.eq_ignore_ascii_case("disabled"))
        {
            crate::native_bridge::element::range_input::recheck_drag(scope, host_ptr);
        }
        if namespace.is_none_or(str::is_empty) && local_name == "blocking" {
            self.remove_explicit_render_blocker_if_token_removed(handle);
        }
        self.handle_details_attribute_change(
            scope, host_ptr, handle, namespace, local_name, old_value, new_value, options,
        );
        crate::native_bridge::element::handle_popover_attribute_change(
            scope, host_ptr, handle, namespace, local_name, old_value, new_value,
        );
    }

    pub(crate) fn set_text_content(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        value: impl Into<DomStringValue>,
    ) -> bool {
        self.set_text_content_with_reaction_policy(
            scope,
            host_ptr,
            handle,
            value.into(),
            TextContentReactionPolicy::DispatchNow,
        )
    }

    pub(crate) fn set_text_content_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        value: impl Into<DomStringValue>,
    ) -> bool {
        self.set_text_content_with_reaction_policy(
            scope,
            host_ptr,
            handle,
            value.into(),
            TextContentReactionPolicy::AppendToCurrentQueue,
        )
    }

    fn set_text_content_with_reaction_policy(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        value: DomStringValue,
        reaction_policy: TextContentReactionPolicy,
    ) -> bool {
        if matches!(reaction_policy, TextContentReactionPolicy::DispatchNow) {
            return custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
                self.set_text_content_with_reaction_policy(
                    scope,
                    host_ptr,
                    handle,
                    value,
                    TextContentReactionPolicy::AppendToCurrentQueue,
                )
            });
        }
        let started = dom_binding_timing_started();
        let node_type = self.dom_host.node(handle).map(Node::node_type);
        if node_type.is_some_and(|node_type| {
            matches!(node_type, NodeType::Element | NodeType::DocumentFragment)
        }) {
            let node = if value.is_empty() {
                if self.dom_host.first_child(handle).is_none() {
                    return false;
                }
                None
            } else {
                let Some(document) = self.dom_host.owner_document_handle(handle) else {
                    return false;
                };
                Some(self.create_text_node_for_document(document, value))
            };
            let changed = self.replace_all_children_appending_to_current_reaction_queue(
                scope, host_ptr, handle, node,
            );
            record_dom_binding_timing("dom.setTextContent", started);
            return changed;
        }
        let changed = self.set_character_data_value_in_current_reaction_queue(
            scope, host_ptr, handle, value, true,
        );
        record_dom_binding_timing("dom.setTextContent", started);
        changed
    }

    pub(crate) fn set_character_data_value(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        value: DomStringValue,
        force_mutation_record: bool,
    ) -> bool {
        custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
            self.set_character_data_value_in_current_reaction_queue(
                scope,
                host_ptr,
                handle,
                value,
                force_mutation_record,
            )
        })
    }

    pub(crate) fn set_processing_instruction_attributes(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        attributes: moli_dom::native::ProcessingInstructionAttributes,
    ) -> bool {
        custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
            let break_after_change = unsafe { &*host_ptr }.has_dom_debugger_dom_breakpoints()
                && self
                    .dom_host
                    .node(handle)
                    .and_then(Node::character_data_value)
                    .is_some_and(|previous| previous != &attributes.serialize());
            let effects = self
                .dom_host
                .set_processing_instruction_attributes_effects(handle, attributes);
            if break_after_change && effects.did_change() {
                unsafe { &mut *host_ptr }.break_on_dom_debugger_character_data_modified(handle);
            }
            self.apply_runtime_mutation_effects(
                scope,
                host_ptr,
                effects,
                RuntimeMutationOptions::js_dom_api(),
            )
        })
    }

    fn set_character_data_value_in_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        value: DomStringValue,
        force_mutation_record: bool,
    ) -> bool {
        let break_after_character_data_change = unsafe { &*host_ptr }
            .has_dom_debugger_dom_breakpoints()
            && self
                .dom_host
                .node(handle)
                .and_then(Node::character_data_value)
                .is_some_and(|previous| previous != &value);
        let effects =
            self.dom_host
                .set_character_data_value_effects(handle, value, force_mutation_record);
        if break_after_character_data_change && effects.did_change() {
            unsafe { &mut *host_ptr }.break_on_dom_debugger_character_data_modified(handle);
        }
        self.apply_runtime_mutation_effects(
            scope,
            host_ptr,
            effects,
            RuntimeMutationOptions::js_dom_api(),
        )
    }

    pub(crate) fn split_text(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        offset: usize,
        original: &[u16],
    ) -> Option<DomHandle> {
        let original_len = original.len();
        let (left, right) = original.split_at(offset);
        let next_sibling = self.dom_host.node(handle).and_then(Node::next_sibling);
        let parent = self.dom_host.node(handle).and_then(Node::parent_node);

        let original_node_type = self.dom_host.node(handle).map(Node::node_type)?;
        let owner_document = self.dom_host.owner_document_handle(handle)?;
        let _ = self.set_character_data_value(
            scope,
            host_ptr,
            handle,
            DomStringValue::from_utf16(left),
            true,
        );
        let right = DomStringValue::from_utf16(right);
        let new_text = match original_node_type {
            NodeType::CDataSection => self.create_cdata_section_for_document(owner_document, right),
            _ => self.create_text_node_for_document(owner_document, right),
        };
        if let Some(parent) = parent {
            let _ = self.insert_before(scope, host_ptr, parent, new_text, next_sibling);
            context_bootstrap::live_ranges_text_split(
                scope,
                host_ptr,
                handle,
                new_text,
                offset as u32,
            );
        } else {
            context_bootstrap::live_ranges_character_data_edit(
                scope,
                handle,
                offset as u32,
                original_len.saturating_sub(offset) as u32,
                0,
            );
        }
        Some(new_text)
    }

    pub(crate) fn set_svg_base_value(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        property: moli_svg::SvgPropertyId,
        value: &moli_svg::SvgValue,
    ) -> Result<bool, moli_svg::SvgValueError> {
        let write = self
            .dom_host
            .svg_element(handle)
            .ok_or(moli_svg::SvgValueError::UnsupportedProperty)?
            .prepare_base_value(property, value)?;
        let name = property.name();
        let (namespace, prefix, qualified_name) = if name.namespace == moli_svg::XLINK_NAMESPACE {
            (Some(name.namespace), Some("xlink"), "xlink:href")
        } else {
            (None, None, name.local_name)
        };
        Ok(self.set_attribute_ns_with_options(
            scope,
            host_ptr,
            handle,
            namespace,
            prefix,
            name.local_name,
            qualified_name,
            NamespacedAttributeWrite::Svg(write),
            AttributeChangedReactionPolicy::DispatchNow.into(),
        ))
    }

    pub(crate) fn set_attribute(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        value: &str,
    ) -> bool {
        self.set_attribute_with_reaction_policy(
            scope,
            host_ptr,
            handle,
            name,
            value,
            AttributeChangedReactionPolicy::DispatchNow,
        )
    }

    pub(crate) fn set_attribute_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        value: &str,
    ) -> bool {
        self.set_attribute_with_reaction_policy(
            scope,
            host_ptr,
            handle,
            name,
            value,
            AttributeChangedReactionPolicy::EnqueueInCurrentQueue,
        )
    }

    fn set_attribute_with_reaction_policy(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        value: &str,
        reaction_policy: AttributeChangedReactionPolicy,
    ) -> bool {
        self.set_attribute_with_reaction_policy_and_options(
            scope,
            host_ptr,
            handle,
            name,
            value,
            reaction_policy,
            RuntimeMutationOptions::js_dom_api(),
            None,
        )
    }

    pub(crate) fn set_style_attribute_from_cssom_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        source: crate::css_style::CssomStyleAttribute,
        value: &str,
        declarations_changed: bool,
    ) {
        unsafe { &mut *host_ptr }.break_on_dom_debugger_will_modify_dom_attribute(handle);
        let was_cssom = self
            .dom_host
            .dom()
            .find_attribute(handle, "style")
            .is_some_and(moli_dom::native::Attribute::style_is_cssom_authored);
        let (effects, old_value, new_value) = self
            .dom_host
            .set_cssom_style_attribute(handle, Box::new(source), Some(value))
            .into_parts();
        // Same-value observer records can be queued without changing the style input.
        let style_input_changed = old_value != new_value || !was_cssom || declarations_changed;
        let changed = self.apply_cssom_style_attribute_effects(
            scope,
            host_ptr,
            handle,
            effects,
            style_input_changed,
        );
        let old_value_text = old_value.as_deref().and_then(DomStringValue::as_str);
        if should_dispatch_attribute_changed_for_set(changed, old_value_text, value) {
            self.apply_attribute_changed_reaction_policy(
                scope,
                host_ptr,
                handle,
                "style",
                None,
                old_value,
                new_value,
                AttributeChangedReactionPolicy::EnqueueInCurrentQueue,
            );
        }
    }

    pub(crate) fn apply_cssom_style_attribute_effects(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        effects: DomMutationEffects,
        style_input_changed: bool,
    ) -> bool {
        if style_input_changed {
            self.note_inline_style_attribute_activity(host_ptr, handle, "style");
            // A deferred CSSOM write has no attribute effects to invalidate
            // the Mock policy's published frame viewport.
            if effects.style().attribute_mutations().is_empty()
                && self.dom_host.is_html_element_named(handle, "iframe")
            {
                unsafe { &*host_ptr }.invalidate_mock_frame_viewports([handle]);
            }
        }
        self.apply_runtime_mutation_effects(
            scope,
            host_ptr,
            effects,
            RuntimeMutationOptions::js_dom_api(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn set_attribute_with_reaction_policy_and_options(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        value: &str,
        reaction_policy: AttributeChangedReactionPolicy,
        mutation_options: RuntimeMutationOptions,
        source_location: Option<Arc<crate::dom::native::SourceLocation>>,
    ) -> bool {
        let started = dom_binding_timing_started();
        unsafe { &mut *host_ptr }.break_on_dom_debugger_will_modify_dom_attribute(handle);
        trace_resource_dom_mutation(
            &self.dom_host,
            "setAttribute",
            handle,
            Some(name),
            Some(value),
        );
        let state = style_state_impact_for_attribute_mutation(&self.dom_host, handle, None, name);
        let old_style_state = self.retained_old_style_state_for_impact(host_ptr, handle, state);
        let derived_old_style_states = self.retained_derived_old_style_states_for_attribute_impact(
            host_ptr, handle, None, name, state,
        );
        let (effects, old_value, new_value) = self
            .dom_host
            .set_attribute_mutation_outcome(handle, name, value)
            .into_parts();
        self.set_attribute_source_location(handle, None, name, source_location);
        let old_value_text = old_value.as_deref().map(DomStringValue::as_str_lossy);
        let additional_attribute_changes =
            Self::additional_attribute_changes(&effects, handle, None, name);
        if old_value_text != Some(value) {
            self.note_inline_style_attribute_activity(host_ptr, handle, name);
        }
        let changed =
            self.apply_runtime_mutation_effects(scope, host_ptr, effects, mutation_options);
        if changed {
            self.handle_builtin_element_attribute_change(
                scope,
                host_ptr,
                handle,
                None,
                name,
                old_value_text,
                Some(value),
                reaction_policy.into(),
            );
            self.note_attribute_state_style_activity_if_needed(
                host_ptr,
                handle,
                state,
                old_style_state,
            );
            self.note_derived_element_state_style_activity(host_ptr, &derived_old_style_states);
        }
        if should_dispatch_attribute_changed_for_set(changed, old_value_text, value) {
            // Only qualified-name operations fold ASCII case, and only for
            // HTML elements in HTML documents. setAttributeNS keeps its name.
            let normalized = if name.bytes().any(|b| b.is_ascii_uppercase()) {
                self.dom_host.normalized_attribute_name(handle, name)
            } else {
                None
            };
            self.apply_attribute_changed_reaction_policy(
                scope,
                host_ptr,
                handle,
                normalized.as_deref().unwrap_or(name),
                None,
                old_value.clone(),
                new_value,
                reaction_policy,
            );
        }
        self.dispatch_additional_attribute_changed_reactions(
            scope,
            host_ptr,
            &additional_attribute_changes,
            reaction_policy,
        );
        if changed {
            self.dispatch_custom_element_form_state_attribute_change(scope, host_ptr, handle, name);
        }
        if changed && name == "disabled" && self.dom_host.is_html_element_named(handle, "link") {
            let _ = self.dom_host.set_link_explicitly_enabled(handle, false);
        }
        if (changed || old_value_text == Some(value))
            && !Self::apply_frame_owner_attribute_mutation_followup(
                scope, host_ptr, handle, name, false,
            )
        {
            return changed;
        }
        record_dom_binding_timing(
            attribute_operation_for_handle(&self.dom_host, "dom.setAttribute", handle, name),
            started,
        );
        changed
    }

    pub(crate) fn set_attribute_utf16_units_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        value: &str,
        units: Vec<u16>,
    ) -> bool {
        self.set_attribute_utf16_units_with_reaction_policy(
            scope,
            host_ptr,
            handle,
            name,
            value,
            units,
            AttributeChangedReactionPolicy::EnqueueInCurrentQueue,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn set_attribute_utf16_units_with_reaction_policy(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        value: &str,
        units: Vec<u16>,
        reaction_policy: AttributeChangedReactionPolicy,
    ) -> bool {
        let started = dom_binding_timing_started();
        unsafe { &mut *host_ptr }.break_on_dom_debugger_will_modify_dom_attribute(handle);
        trace_resource_dom_mutation(
            &self.dom_host,
            "setAttribute",
            handle,
            Some(name),
            Some(value),
        );
        let state = style_state_impact_for_attribute_mutation(&self.dom_host, handle, None, name);
        let old_style_state = self.retained_old_style_state_for_impact(host_ptr, handle, state);
        let derived_old_style_states = self.retained_derived_old_style_states_for_attribute_impact(
            host_ptr, handle, None, name, state,
        );
        let (effects, old_value, new_value) = self
            .dom_host
            .set_attribute_utf16_units_mutation_outcome(handle, name, value, units)
            .into_parts();
        self.set_attribute_source_location(handle, None, name, None);
        let old_value_text = old_value.as_deref().map(DomStringValue::as_str_lossy);
        let additional_attribute_changes =
            Self::additional_attribute_changes(&effects, handle, None, name);
        if old_value_text != Some(value) {
            self.note_inline_style_attribute_activity(host_ptr, handle, name);
        }
        let changed = self.apply_runtime_mutation_effects(
            scope,
            host_ptr,
            effects,
            RuntimeMutationOptions::js_dom_api(),
        );
        if changed {
            self.handle_builtin_element_attribute_change(
                scope,
                host_ptr,
                handle,
                None,
                name,
                old_value_text,
                Some(value),
                reaction_policy.into(),
            );
            self.note_attribute_state_style_activity_if_needed(
                host_ptr,
                handle,
                state,
                old_style_state,
            );
            self.note_derived_element_state_style_activity(host_ptr, &derived_old_style_states);
        }
        if should_dispatch_attribute_changed_for_set(changed, old_value_text, value) {
            self.apply_attribute_changed_reaction_policy(
                scope,
                host_ptr,
                handle,
                name,
                None,
                old_value.clone(),
                new_value,
                reaction_policy,
            );
        }
        self.dispatch_additional_attribute_changed_reactions(
            scope,
            host_ptr,
            &additional_attribute_changes,
            reaction_policy,
        );
        if changed {
            self.dispatch_custom_element_form_state_attribute_change(scope, host_ptr, handle, name);
        }
        if changed && name == "disabled" && self.dom_host.is_html_element_named(handle, "link") {
            let _ = self.dom_host.set_link_explicitly_enabled(handle, false);
        }
        if (changed || old_value_text == Some(value))
            && !Self::apply_frame_owner_attribute_mutation_followup(
                scope, host_ptr, handle, name, false,
            )
        {
            return changed;
        }
        record_dom_binding_timing(
            attribute_operation_for_handle(&self.dom_host, "dom.setAttribute", handle, name),
            started,
        );
        changed
    }

    /// Applies frame-owner element semantics after an accepted attribute mutation. Returns false
    /// only when a `srcdoc` navigate event canceled the navigation.
    fn apply_frame_owner_attribute_mutation_followup(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        removed: bool,
    ) -> bool {
        if !unsafe { &*host_ptr }.frame_owner_attribute_requires_child_refresh(handle, name) {
            return true;
        }
        if name.eq_ignore_ascii_case("loading") {
            unsafe { &mut *host_ptr }.iframe_loading_attribute_changed(handle);
            return true;
        }
        let is_srcdoc = name.eq_ignore_ascii_case("srcdoc");
        let srcdoc_set = is_srcdoc && !removed;
        if srcdoc_set && !Self::dispatch_child_srcdoc_navigation_event(scope, host_ptr, handle) {
            unsafe { &mut *host_ptr }.cancel_child_browsing_context_attribute_navigation(handle);
            return false;
        }
        let runtime = unsafe { &mut *host_ptr };
        runtime.clear_object_fallback_for_attribute_change(handle, name);
        let is_navigation_attribute =
            runtime.frame_owner_navigation_attribute_matches(handle, name);
        if is_navigation_attribute || is_srcdoc {
            runtime.clear_child_frame_navigation_attribute_state(handle);
        }
        if is_srcdoc {
            runtime.clear_child_browsing_context_cached_snapshot_for_navigation(handle);
        }
        let navigation_attribute_changed = is_srcdoc
            || (is_navigation_attribute && !runtime.dom_host().has_attribute(handle, "srcdoc"));
        runtime.refresh_child_browsing_context_and_queue_ready_work(
            scope,
            handle,
            navigation_attribute_changed,
        );
        if !removed
            && is_navigation_attribute
            && runtime.run_child_frame_attribute_fragment_navigation(scope, handle)
        {
            return true;
        }
        // A srcdoc attribute change only queues a navigation. Keep the live
        // Document's History and Navigation objects intact until it commits.
        if !is_srcdoc
            && is_navigation_attribute
            && (removed
                || !runtime.child_browsing_context_attribute_bootstrap_requires_async_load(handle))
        {
            runtime.sync_existing_child_browsing_context_window_state(scope, handle);
        }
        true
    }

    fn dispatch_child_srcdoc_navigation_event(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
    ) -> bool {
        let child_window = {
            unsafe { &mut *host_ptr }.existing_child_browsing_context_window_wrapper(scope, handle)
        };
        let Some(child_window) = child_window else {
            return true;
        };
        context_bootstrap::dispatch_srcdoc_navigation_navigate_event_for_window(scope, child_window)
    }

    pub(crate) fn remove_attribute(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
    ) -> bool {
        self.remove_attribute_with_reaction_policy(
            scope,
            host_ptr,
            handle,
            name,
            AttributeChangedReactionPolicy::DispatchNow,
        )
    }

    pub(crate) fn remove_attribute_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
    ) -> bool {
        self.remove_attribute_with_reaction_policy(
            scope,
            host_ptr,
            handle,
            name,
            AttributeChangedReactionPolicy::EnqueueInCurrentQueue,
        )
    }

    fn remove_attribute_with_reaction_policy(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        reaction_policy: AttributeChangedReactionPolicy,
    ) -> bool {
        let started = dom_binding_timing_started();
        if self.dom_host.has_attribute_by_qualified_name(handle, name) {
            unsafe { &mut *host_ptr }.break_on_dom_debugger_will_modify_dom_attribute(handle);
        }
        let state = style_state_impact_for_attribute_mutation(&self.dom_host, handle, None, name);
        let old_style_state = self.retained_old_style_state_for_impact(host_ptr, handle, state);
        let derived_old_style_states = self.retained_derived_old_style_states_for_attribute_impact(
            host_ptr, handle, None, name, state,
        );
        let attr_target = self
            .dom_host
            .dom()
            .find_attribute_by_qualified_name(handle, name)
            .map(|attribute| {
                (
                    (!attribute.namespace().is_empty()).then(|| attribute.namespace().to_owned()),
                    attribute.local_name().to_owned(),
                )
            });
        if let Some((namespace, local_name)) = &attr_target {
            crate::native_bridge::document::detach_cached_attr_for_removal(
                scope,
                host_ptr,
                handle,
                namespace.as_deref(),
                local_name,
            );
        }
        let (effects, old_value, new_value) = self
            .dom_host
            .remove_attribute_mutation_outcome(handle, name)
            .into_parts();
        let old_value_text = old_value.as_deref().map(DomStringValue::as_str_lossy);
        if old_value.is_some() {
            self.note_inline_style_attribute_activity(host_ptr, handle, name);
        }
        let changed = self.apply_runtime_mutation_effects(
            scope,
            host_ptr,
            effects,
            RuntimeMutationOptions::js_dom_api(),
        );
        if changed {
            self.handle_builtin_element_attribute_change(
                scope,
                host_ptr,
                handle,
                None,
                name,
                old_value_text,
                None,
                reaction_policy.into(),
            );
            self.note_attribute_state_style_activity_if_needed(
                host_ptr,
                handle,
                state,
                old_style_state,
            );
            self.note_derived_element_state_style_activity(host_ptr, &derived_old_style_states);
            if name.eq_ignore_ascii_case("style") {
                let runtime = unsafe { &mut *host_ptr };
                runtime.clear_element_inline_style_base_url(handle);
            }
        }
        if changed {
            let (namespace, local_name) = attr_target
                .as_ref()
                .map_or((None, name), |(ns, local)| (ns.as_deref(), local.as_str()));
            self.apply_attribute_changed_reaction_policy(
                scope,
                host_ptr,
                handle,
                local_name,
                namespace,
                old_value.clone(),
                new_value,
                reaction_policy,
            );
        }
        if changed && name == "disabled" && self.dom_host.is_html_element_named(handle, "link") {
            let _ = self.dom_host.set_link_explicitly_enabled(handle, true);
        }
        if changed {
            self.dispatch_custom_element_form_state_attribute_change(scope, host_ptr, handle, name);
        }
        if changed
            && !Self::apply_frame_owner_attribute_mutation_followup(
                scope, host_ptr, handle, name, true,
            )
        {
            return changed;
        }
        record_dom_binding_timing("dom.removeAttribute", started);
        changed
    }

    fn dispatch_custom_element_form_state_attribute_change(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
    ) {
        if name.eq_ignore_ascii_case("form") {
            custom_elements::dispatch_form_association_callback_if_needed(scope, host_ptr, handle);
        }
        if name.eq_ignore_ascii_case("id") && self.dom_host.is_html_element_named(handle, "form") {
            custom_elements::dispatch_form_association_callbacks_for_all(scope, host_ptr);
        }
        if name.eq_ignore_ascii_case("disabled") {
            custom_elements::dispatch_form_disabled_callbacks_in_subtree(scope, host_ptr, handle);
        }
    }

    pub(crate) fn remove_attribute_ns_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) -> bool {
        self.remove_attribute_ns_with_options(
            scope,
            host_ptr,
            handle,
            namespace,
            local_name,
            AttributeChangedReactionPolicy::EnqueueInCurrentQueue.into(),
        )
    }

    fn remove_attribute_ns_with_options(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
        options: AttributeChangeOptions,
    ) -> bool {
        let reaction_policy = options.reaction_policy;
        let started = dom_binding_timing_started();
        if self
            .dom_host
            .node(handle)
            .and_then(Node::as_element)
            .is_some_and(|element| {
                element
                    .attribute_ns(namespace.unwrap_or_default(), local_name)
                    .is_some()
            })
        {
            unsafe { &mut *host_ptr }.break_on_dom_debugger_will_modify_dom_attribute(handle);
        }
        let state = style_state_impact_for_attribute_mutation(
            &self.dom_host,
            handle,
            namespace,
            local_name,
        );
        let old_style_state = self.retained_old_style_state_for_impact(host_ptr, handle, state);
        let derived_old_style_states = self.retained_derived_old_style_states_for_attribute_impact(
            host_ptr, handle, namespace, local_name, state,
        );
        crate::native_bridge::document::detach_cached_attr_for_removal(
            scope, host_ptr, handle, namespace, local_name,
        );
        let (effects, old_value, new_value) = self
            .dom_host
            .remove_attribute_ns_mutation_outcome(handle, namespace, local_name)
            .into_parts();
        let old_value_text = old_value.as_deref().map(DomStringValue::as_str_lossy);
        if old_value.is_some() {
            self.note_inline_style_attribute_activity(host_ptr, handle, local_name);
        }
        let changed = self.apply_runtime_mutation_effects(
            scope,
            host_ptr,
            effects,
            RuntimeMutationOptions::js_dom_api(),
        );
        if changed {
            self.handle_builtin_element_attribute_change(
                scope,
                host_ptr,
                handle,
                namespace,
                local_name,
                old_value_text,
                None,
                options,
            );
            self.note_attribute_state_style_activity_if_needed(
                host_ptr,
                handle,
                state,
                old_style_state,
            );
            self.note_derived_element_state_style_activity(host_ptr, &derived_old_style_states);
            if namespace.is_none() && local_name.eq_ignore_ascii_case("style") {
                let runtime = unsafe { &mut *host_ptr };
                runtime.clear_element_inline_style_base_url(handle);
            }
        }
        if changed {
            self.apply_attribute_changed_reaction_policy(
                scope,
                host_ptr,
                handle,
                local_name,
                namespace,
                old_value.clone(),
                new_value,
                reaction_policy,
            );
        }
        if changed
            && namespace.is_none()
            && local_name == "disabled"
            && self.dom_host.is_html_element_named(handle, "link")
        {
            let _ = self.dom_host.set_link_explicitly_enabled(handle, true);
        }
        if changed && namespace.is_none() {
            self.dispatch_custom_element_form_state_attribute_change(
                scope, host_ptr, handle, local_name,
            );
            Self::apply_frame_owner_attribute_mutation_followup(
                scope, host_ptr, handle, local_name, true,
            );
        }
        record_dom_binding_timing("dom.removeAttributeNS", started);
        changed
    }

    pub(crate) fn set_attribute_ns(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        qualified_name: &str,
        value: &str,
    ) -> bool {
        self.set_attribute_ns_with_options(
            scope,
            host_ptr,
            handle,
            namespace,
            prefix,
            local_name,
            qualified_name,
            NamespacedAttributeWrite::Text(value),
            AttributeChangedReactionPolicy::DispatchNow.into(),
        )
    }

    pub(crate) fn set_attribute_ns_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        qualified_name: &str,
        value: &str,
    ) -> bool {
        self.set_attribute_ns_with_options(
            scope,
            host_ptr,
            handle,
            namespace,
            prefix,
            local_name,
            qualified_name,
            NamespacedAttributeWrite::Text(value),
            AttributeChangedReactionPolicy::EnqueueInCurrentQueue.into(),
        )
    }

    pub(crate) fn set_attribute_ns_utf16_units_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        qualified_name: &str,
        value: &str,
        units: Vec<u16>,
        replace_existing_prefix: bool,
    ) -> bool {
        self.set_attribute_ns_with_options(
            scope,
            host_ptr,
            handle,
            namespace,
            prefix,
            local_name,
            qualified_name,
            NamespacedAttributeWrite::Utf16(value, units, replace_existing_prefix),
            AttributeChangedReactionPolicy::EnqueueInCurrentQueue.into(),
        )
    }

    fn set_attribute_ns_with_options(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        qualified_name: &str,
        write: NamespacedAttributeWrite<'_>,
        options: AttributeChangeOptions,
    ) -> bool {
        let reaction_policy = options.reaction_policy;
        let value = match write {
            NamespacedAttributeWrite::Text(value) | NamespacedAttributeWrite::Utf16(value, ..) => {
                value
            }
            NamespacedAttributeWrite::Svg(ref write) => write.serialized(),
        };
        let started = dom_binding_timing_started();
        unsafe { &mut *host_ptr }.break_on_dom_debugger_will_modify_dom_attribute(handle);
        trace_resource_dom_mutation(
            &self.dom_host,
            "setAttributeNS",
            handle,
            Some(qualified_name),
            Some(value),
        );
        let state = style_state_impact_for_attribute_mutation(
            &self.dom_host,
            handle,
            namespace,
            local_name,
        );
        let old_style_state = self.retained_old_style_state_for_impact(host_ptr, handle, state);
        let derived_old_style_states = self.retained_derived_old_style_states_for_attribute_impact(
            host_ptr, handle, namespace, local_name, state,
        );
        let outcome = match write {
            NamespacedAttributeWrite::Utf16(_, units, true) => {
                self.dom_host.set_attribute_node_mutation_outcome(
                    handle, namespace, prefix, local_name, value, units,
                )
            }
            NamespacedAttributeWrite::Utf16(_, units, false) => {
                self.dom_host.set_attribute_ns_utf16_units_mutation_outcome(
                    handle, namespace, prefix, local_name, value, units,
                )
            }
            NamespacedAttributeWrite::Text(_) => self
                .dom_host
                .set_attribute_ns_mutation_outcome(handle, namespace, prefix, local_name, value),
            NamespacedAttributeWrite::Svg(ref write) => write.apply(&mut self.dom_host),
        };
        let (effects, old_value, new_value) = outcome.into_parts();
        self.set_attribute_source_location(handle, namespace, local_name, None);
        let old_value_text = old_value.as_deref().map(DomStringValue::as_str_lossy);
        let additional_attribute_changes =
            Self::additional_attribute_changes(&effects, handle, namespace, local_name);
        if old_value_text != Some(value) {
            self.note_inline_style_attribute_activity(host_ptr, handle, local_name);
        }
        let changed = self.apply_runtime_mutation_effects(
            scope,
            host_ptr,
            effects,
            RuntimeMutationOptions::js_dom_api(),
        );
        if changed {
            self.handle_builtin_element_attribute_change(
                scope,
                host_ptr,
                handle,
                namespace,
                local_name,
                old_value_text,
                Some(value),
                options,
            );
            self.note_attribute_state_style_activity_if_needed(
                host_ptr,
                handle,
                state,
                old_style_state,
            );
            self.note_derived_element_state_style_activity(host_ptr, &derived_old_style_states);
        }
        if should_dispatch_attribute_changed_for_set(changed, old_value_text, value) {
            self.apply_attribute_changed_reaction_policy(
                scope,
                host_ptr,
                handle,
                local_name,
                namespace,
                old_value.clone(),
                new_value,
                reaction_policy,
            );
        }
        self.dispatch_additional_attribute_changed_reactions(
            scope,
            host_ptr,
            &additional_attribute_changes,
            reaction_policy,
        );
        if changed
            && namespace.is_none()
            && local_name == "disabled"
            && self.dom_host.is_html_element_named(handle, "link")
        {
            let _ = self.dom_host.set_link_explicitly_enabled(handle, false);
        }
        if changed && namespace.is_none() {
            self.dispatch_custom_element_form_state_attribute_change(
                scope, host_ptr, handle, local_name,
            );
        }
        if namespace.is_none() && (changed || old_value_text == Some(value)) {
            Self::apply_frame_owner_attribute_mutation_followup(
                scope, host_ptr, handle, local_name, false,
            );
        }
        record_dom_binding_timing(
            attribute_operation_for_handle(
                &self.dom_host,
                "dom.setAttributeNS",
                handle,
                local_name,
            ),
            started,
        );
        changed
    }

    pub(crate) fn set_parser_custom_element_token_attribute(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        attribute: &crate::dom::native::Attribute,
        source_location: Option<Arc<crate::dom::native::SourceLocation>>,
    ) -> bool {
        let namespace = (!attribute.namespace().is_empty()).then_some(attribute.namespace());
        if namespace.is_none() && attribute.prefix().is_none() {
            self.set_attribute_with_reaction_policy_and_options(
                scope,
                host_ptr,
                handle,
                attribute.local_name(),
                attribute.value(),
                AttributeChangedReactionPolicy::EnqueueInCurrentQueue,
                RuntimeMutationOptions::js_dom_api(),
                source_location,
            )
        } else {
            let qualified_name = attribute.name();
            self.set_attribute_ns_with_options(
                scope,
                host_ptr,
                handle,
                namespace,
                attribute.prefix(),
                attribute.local_name(),
                &qualified_name,
                NamespacedAttributeWrite::Text(attribute.value()),
                AttributeChangedReactionPolicy::EnqueueInCurrentQueue.into(),
            )
        }
    }

    pub(crate) fn set_boolean_attribute(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        enabled: bool,
    ) -> bool {
        self.set_boolean_attribute_with_options(
            scope,
            host_ptr,
            handle,
            name,
            enabled,
            AttributeChangedReactionPolicy::DispatchNow.into(),
        )
    }

    pub(crate) fn set_reflected_boolean_attribute_appending_to_current_reaction_queue(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        enabled: bool,
    ) {
        self.set_boolean_attribute_with_options(
            scope,
            host_ptr,
            handle,
            name,
            enabled,
            AttributeChangedReactionPolicy::EnqueueInCurrentQueue.into(),
        );
    }

    fn set_boolean_attribute_with_options(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        enabled: bool,
        options: AttributeChangeOptions,
    ) -> bool {
        if enabled {
            self.set_attribute_ns_with_options(
                scope,
                host_ptr,
                handle,
                None,
                None,
                name,
                name,
                NamespacedAttributeWrite::Text(""),
                options,
            )
        } else {
            self.remove_attribute_ns_with_options(scope, host_ptr, handle, None, name, options)
        }
    }

    fn note_attribute_state_style_activity_if_needed(
        &self,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        state: StyloElementState,
        old_style_state: Option<StyloElementState>,
    ) {
        if !state.is_empty() {
            unsafe { &mut *host_ptr }.note_element_state_style_activity_with_old_state(
                handle,
                state,
                old_style_state,
            );
        }
    }

    fn apply_attribute_changed_reaction_policy(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        name: &str,
        namespace: Option<&str>,
        old_value: Option<Arc<DomStringValue>>,
        new_value: Option<Arc<DomStringValue>>,
        policy: AttributeChangedReactionPolicy,
    ) {
        if name == "href"
            && matches!(namespace, None | Some("http://www.w3.org/1999/xlink"))
            && self
                .dom_host
                .element(handle)
                .is_some_and(|element| element.is_svg_element("use"))
        {
            crate::network_host::queue_svg_use_resource(
                scope,
                unsafe { &mut *host_ptr },
                handle,
                crate::types::SubresourceRequestInitiatorType::Script,
            );
        }

        if namespace.is_none()
            && name.eq_ignore_ascii_case("multiple")
            && old_value.is_some()
            && new_value.is_none()
            && self.dom_host.is_html_element_named(handle, "select")
        {
            self.normalize_single_select_selectedness(scope, host_ptr, handle);
        }
        if let Some(previous) = self.sync_event_handler_content_attribute(
            scope,
            host_ptr,
            handle,
            name,
            namespace,
            new_value.clone(),
        ) {
            unsafe { &mut *host_ptr }.release_event_callback(previous);
        }
        match policy {
            AttributeChangedReactionPolicy::DispatchNow => {
                custom_elements::dispatch_attribute_changed_callback(
                    scope, host_ptr, handle, name, namespace, old_value, new_value,
                );
            }
            AttributeChangedReactionPolicy::EnqueueInCurrentQueue => {
                custom_elements::enqueue_attribute_changed_callback(
                    scope, host_ptr, handle, name, namespace, old_value, new_value,
                );
            }
        }
    }

    fn normalize_single_select_selectedness(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        select: DomHandle,
    ) {
        let options = self.dom_host.select_option_elements(select);
        let selected = options.iter().copied().find(|&option| {
            self.dom_host
                .node(option)
                .and_then(Node::as_element)
                .is_some_and(Element::selected)
        });
        if let Some(selected) = selected {
            for option in options {
                let dirty = self
                    .dom_host
                    .node(option)
                    .and_then(Node::as_element)
                    .is_some_and(Element::selected_dirty);
                let _ = self.set_selected_state_with_dirty(
                    scope,
                    host_ptr,
                    option,
                    option == selected,
                    dirty,
                );
            }
            let _ = self.set_select_explicit_none(scope, host_ptr, select, false);
        }
    }

    pub(crate) fn assign_nodes_to_slot(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        slot: DomHandle,
        nodes: Vec<DomHandle>,
    ) {
        let effects = self.dom_host.assign_nodes_to_slot(slot, nodes);
        self.apply_runtime_mutation_effects(
            scope,
            host_ptr,
            effects,
            RuntimeMutationOptions::js_dom_api(),
        );
    }

    pub(super) fn set_attribute_source_location(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        name: &str,
        location: Option<Arc<crate::dom::native::SourceLocation>>,
    ) {
        if let Some(element) = self
            .dom_host
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
        {
            element.set_attribute_source_location(namespace.unwrap_or_default(), name, location);
        }
    }

    fn retained_old_style_state_for_impact(
        &self,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        state: StyloElementState,
    ) -> Option<StyloElementState> {
        (!state.is_empty())
            .then(|| unsafe { &*host_ptr }.retained_current_element_state(handle))
            .flatten()
    }

    fn retained_derived_old_style_states_for_attribute_impact(
        &self,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        namespace: Option<&str>,
        name: &str,
        state: StyloElementState,
    ) -> Vec<(DomHandle, StyloElementState, Option<StyloElementState>)> {
        if namespace.is_some() || state.is_empty() {
            return Vec::new();
        }
        let normalized_name =
            style_engine::normalized_style_attribute_name(&self.dom_host, handle, name);
        self.derived_state_impacts_for_element_state(handle, &normalized_name, state)
            .into_iter()
            .map(|(derived_handle, derived_state)| {
                let old_state = self.retained_old_style_state_for_impact(
                    host_ptr,
                    derived_handle,
                    derived_state,
                );
                (derived_handle, derived_state, old_state)
            })
            .collect()
    }

    fn derived_state_impacts_for_element_state(
        &self,
        handle: DomHandle,
        attribute_name: &str,
        state: StyloElementState,
    ) -> Vec<(DomHandle, StyloElementState)> {
        let mut impacts = Vec::new();
        if state.intersects(StyloElementState::VALIDITY_STATES) {
            self.push_validity_container_impacts(handle, &mut impacts);
        }
        // A type change can add or remove a participant. A disabled fieldset
        // can change the effective state of several participants at once.
        let affects_ranges = match attribute_name {
            "type" => self.dom_host.is_html_element_named(handle, "input"),
            "disabled" => self
                .dom_host
                .node(handle)
                .and_then(Node::as_element)
                .is_some_and(|element| {
                    element.is_html_fieldset()
                        || (element.is_html_input()
                            && element.input_type() == crate::dom::forms::InputType::Range)
                }),
            _ => false,
        };
        if affects_ranges
            && let Some(group) = std::iter::successors(self.dom_host.parent_node(handle), |&node| {
                self.dom_host.parent_node(node)
            })
            .find(|&node| self.dom_host.is_html_element_named(node, "rangegroup"))
        {
            push_state_impact(
                &mut impacts,
                group,
                StyloElementState::DISABLED | StyloElementState::ENABLED,
            );
        }
        // When this control starts or stops submitting, only the first
        // other submit button can gain or lose :default.
        if state.contains(StyloElementState::DEFAULT)
            && matches!(attribute_name, "type" | "command" | "commandfor")
            && let Some(form) = self.dom_host.form_control_owner(handle)
            && let Some(peer) = self
                .dom_host
                .form_submit_buttons(form)
                .find(|&node| node != handle)
        {
            push_state_impact(&mut impacts, peer, StyloElementState::DEFAULT);
        }
        if attribute_name == "disabled"
            && state.intersects(StyloElementState::DISABLED | StyloElementState::ENABLED)
        {
            for descendant in self.disabled_state_descendant_impacts(handle) {
                push_state_impact(
                    &mut impacts,
                    descendant,
                    StyloElementState::DISABLED
                        | StyloElementState::ENABLED
                        | StyloElementState::VALIDITY_STATES,
                );
                self.push_validity_container_impacts(descendant, &mut impacts);
            }
        }
        if matches!(attribute_name, "headingoffset" | "headingreset")
            && state.intersects(StyloElementState::HEADING_LEVEL_BITS)
        {
            for descendant in stylo_heading_descendants(&self.dom_host, handle) {
                push_state_impact(
                    &mut impacts,
                    descendant,
                    StyloElementState::HEADING_LEVEL_BITS,
                );
            }
        }
        impacts
    }

    fn push_validity_container_impacts(
        &self,
        handle: DomHandle,
        impacts: &mut Vec<(DomHandle, StyloElementState)>,
    ) {
        if let Some(form) = self.dom_host.form_control_owner(handle) {
            push_state_impact(impacts, form, StyloElementState::VALIDITY_STATES);
        }
        let mut current = self.dom_host.parent_node(handle);
        while let Some(parent) = current {
            if self.dom_host.is_html_element_named(parent, "form")
                || self.dom_host.is_html_element_named(parent, "fieldset")
            {
                push_state_impact(impacts, parent, StyloElementState::VALIDITY_STATES);
            }
            current = self.dom_host.parent_node(parent);
        }
    }

    fn disabled_state_descendant_impacts(&self, handle: DomHandle) -> Vec<DomHandle> {
        let Some(element) = self.dom_host.node(handle).and_then(Node::as_element) else {
            return Vec::new();
        };
        let include = match element.local_name() {
            "fieldset" | "rangegroup" => Element::supports_disabled,
            "select" => is_disableable_descendant_for_select,
            "optgroup" => is_disableable_descendant_for_optgroup,
            _ => return Vec::new(),
        };
        let mut out = Vec::new();
        let mut stack = self
            .dom_host
            .child_handles_reversed(handle)
            .collect::<Vec<_>>();
        while let Some(candidate) = stack.pop() {
            if let Some(candidate_element) =
                self.dom_host.node(candidate).and_then(Node::as_element)
            {
                if include(candidate_element) {
                    out.push(candidate);
                }
                stack.extend(self.dom_host.child_handles_reversed(candidate));
            }
        }
        out
    }

    fn note_derived_element_state_style_activity(
        &self,
        host_ptr: *mut PageScriptHost,
        derived_old_style_states: &[(DomHandle, StyloElementState, Option<StyloElementState>)],
    ) {
        let runtime = unsafe { &mut *host_ptr };
        for (handle, state, old_state) in derived_old_style_states {
            runtime.note_element_state_style_activity_with_old_state(*handle, *state, *old_state);
        }
    }

    pub(crate) fn set_input_value(
        &mut self,
        handle: DomHandle,
        value: impl Into<moli_dom::native::DomStringValue>,
    ) -> bool {
        self.dom_host.set_input_value(handle, value)
    }

    pub(crate) fn set_input_value_with_dirty(
        &mut self,
        handle: DomHandle,
        value: impl Into<moli_dom::native::DomStringValue>,
        dirty: bool,
    ) -> bool {
        self.dom_host
            .set_input_value_with_dirty(handle, value, dirty)
    }

    pub(crate) fn set_input_value_from_user_edit(
        &mut self,
        handle: DomHandle,
        value: impl Into<moli_dom::native::DomStringValue>,
    ) -> bool {
        self.dom_host.set_input_value_from_user_edit(handle, value)
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn set_autofilled(&mut self, handle: DomHandle, autofilled: bool) -> bool {
        self.dom_host.set_autofilled_state(handle, autofilled)
    }

    pub(crate) fn set_web_mcp_activity(
        &mut self,
        handle: DomHandle,
        form: bool,
        submit: bool,
    ) -> bool {
        self.dom_host.set_web_mcp_activity(handle, form, submit)
    }

    pub(crate) fn set_input_files(
        &mut self,
        handle: DomHandle,
        files: Vec<crate::dom::native::SelectedFile>,
    ) -> bool {
        self.dom_host.set_input_files(handle, files)
    }

    pub(crate) fn set_selection_range_with_direction(
        &mut self,
        handle: DomHandle,
        start: u32,
        end: u32,
        direction: &str,
    ) -> bool {
        self.dom_host
            .set_selection_range_with_direction(handle, start, end, direction)
    }

    pub(crate) fn set_media_paused(&mut self, handle: DomHandle, paused: bool) -> bool {
        self.dom_host.set_media_paused(handle, paused)
    }

    pub(crate) fn set_media_preserves_pitch(
        &mut self,
        handle: DomHandle,
        preserves_pitch: bool,
    ) -> bool {
        self.dom_host
            .set_media_preserves_pitch(handle, preserves_pitch)
    }

    pub(crate) fn set_media_volume(&mut self, handle: DomHandle, volume: f64) -> bool {
        self.dom_host.set_media_volume(handle, volume)
    }

    pub(crate) fn set_media_muted(&mut self, handle: DomHandle, muted: bool) -> bool {
        self.dom_host.set_media_muted(handle, muted)
    }

    pub(crate) fn set_media_seeking(&mut self, handle: DomHandle, seeking: bool) -> bool {
        self.dom_host.set_media_seeking(handle, seeking)
    }

    pub(crate) fn set_media_playback_rate(&mut self, handle: DomHandle, rate: f64) -> bool {
        self.dom_host.set_media_playback_rate(handle, rate)
    }

    pub(crate) fn set_media_default_playback_rate(&mut self, handle: DomHandle, rate: f64) -> bool {
        self.dom_host.set_media_default_playback_rate(handle, rate)
    }

    pub(crate) fn set_media_current_time(&mut self, handle: DomHandle, current_time: f64) -> bool {
        self.dom_host.set_media_current_time(handle, current_time)
    }

    pub(crate) fn set_media_default_start_position(
        &mut self,
        handle: DomHandle,
        position: f64,
    ) -> bool {
        self.dom_host
            .set_media_default_start_position(handle, position)
    }

    pub(crate) fn set_media_ready_state(&mut self, handle: DomHandle, ready_state: u32) -> bool {
        self.dom_host.set_media_ready_state(handle, ready_state)
    }

    pub(crate) fn set_media_network_state(
        &mut self,
        handle: DomHandle,
        network_state: u32,
    ) -> bool {
        self.dom_host.set_media_network_state(handle, network_state)
    }

    pub(crate) fn set_media_error_code(
        &mut self,
        handle: DomHandle,
        error_code: Option<u32>,
    ) -> bool {
        self.dom_host.set_media_error_code(handle, error_code)
    }

    pub(crate) fn set_checked_state_with_old_states(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        checked: bool,
        old_states: &[(DomHandle, StyloElementState)],
    ) -> bool {
        let _ = scope;
        let changed_handles = self
            .dom_host
            .set_checked_state_changed_handles(handle, checked);
        if !changed_handles.is_empty() {
            let runtime = unsafe { &mut *host_ptr };
            for changed_handle in &changed_handles {
                runtime.note_element_state_style_activity_with_old_state(
                    *changed_handle,
                    StyloElementState::CHECKED
                        | StyloElementState::INDETERMINATE
                        | StyloElementState::VALIDITY_STATES,
                    retained_old_state_for_handle(old_states, *changed_handle),
                );
            }
        }
        !changed_handles.is_empty()
    }

    pub(crate) fn set_checked_state_with_dirty_and_old_states(
        &mut self,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        checked: bool,
        dirty: bool,
        old_states: &[(DomHandle, StyloElementState)],
    ) -> bool {
        let changed_handles = self
            .dom_host
            .set_checked_state_with_dirty_changed_handles(handle, checked, dirty);
        if !changed_handles.is_empty() {
            let runtime = unsafe { &mut *host_ptr };
            for changed_handle in &changed_handles {
                runtime.note_element_state_style_activity_with_old_state(
                    *changed_handle,
                    StyloElementState::CHECKED
                        | StyloElementState::INDETERMINATE
                        | StyloElementState::VALIDITY_STATES,
                    retained_old_state_for_handle(old_states, *changed_handle),
                );
            }
        }
        !changed_handles.is_empty()
    }

    pub(crate) fn set_selected_state(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        selected: bool,
    ) -> bool {
        self.set_selected_state_with_dirty(scope, host_ptr, handle, selected, true)
    }

    pub(crate) fn set_selected_state_with_dirty(
        &mut self,
        _scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        selected: bool,
        dirty: bool,
    ) -> bool {
        let (changed, changed_option_select) =
            self.write_option_selected_state(host_ptr, handle, selected, dirty);
        if changed
            && let Some(select) =
                changed_option_select.filter(|&select| self.is_multiple_select(select))
        {
            self.sync_multiselect_option_clones(host_ptr, select, Some(handle));
        }
        changed
    }

    pub(crate) fn set_multiselect_option_selected(
        &mut self,
        host_ptr: *mut PageScriptHost,
        select: DomHandle,
        option: DomHandle,
        selected: bool,
    ) {
        self.write_option_selected_state(host_ptr, option, selected, true);
        self.sync_multiselect_option_clones(host_ptr, select, None);
    }

    fn write_option_selected_state(
        &mut self,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        selected: bool,
        dirty: bool,
    ) -> (bool, Option<DomHandle>) {
        let runtime = unsafe { &*host_ptr };
        let old_state = runtime.retained_current_element_state(handle);
        let changed_option_select = self
            .dom_host
            .node(handle)
            .and_then(Node::as_element)
            .filter(|option| option.selected() != selected)
            .and_then(|_| self.dom_host.option_nearest_ancestor_select(handle));
        let validity = changed_option_select.map(|select| runtime.snapshot_select_validity(select));
        let changed = self
            .dom_host
            .set_selected_state_with_dirty(handle, selected, dirty);
        if changed {
            let runtime = unsafe { &mut *host_ptr };
            runtime.invalidate_validity_snapshots(validity.into_iter().flatten());
            runtime.note_element_state_style_activity_with_old_state(
                handle,
                StyloElementState::CHECKED | StyloElementState::VALIDITY_STATES,
                old_state,
            );
        }
        (changed, changed_option_select)
    }

    pub(crate) fn set_indeterminate_state(
        &mut self,
        _scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        indeterminate: bool,
    ) -> bool {
        self.set_indeterminate_override(host_ptr, handle, Some(indeterminate))
    }

    pub(crate) fn set_indeterminate_override(
        &mut self,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        value: Option<bool>,
    ) -> bool {
        let Some(element) = self.dom_host.element(handle) else {
            return false;
        };
        if element.indeterminate_override() == value {
            return false;
        }
        let was_mixed = element.is_indeterminate_checkbox();
        let old_state = unsafe { &*host_ptr }.retained_current_element_state(handle);
        let changed = self.dom_host.set_indeterminate_override(handle, value);
        if changed
            && was_mixed
                != self
                    .dom_host
                    .element(handle)
                    .is_some_and(Element::is_indeterminate_checkbox)
        {
            unsafe { &mut *host_ptr }.note_element_state_style_activity_with_old_state(
                handle,
                StyloElementState::INDETERMINATE,
                old_state,
            );
        }
        changed
    }

    pub(crate) fn set_select_explicit_none(
        &mut self,
        _scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        explicit_none: bool,
    ) -> bool {
        let validity = unsafe { &*host_ptr }.snapshot_select_validity(handle);
        let changed = self
            .dom_host
            .set_select_explicit_none_state(handle, explicit_none);
        if changed {
            unsafe { &mut *host_ptr }.invalidate_validity_snapshots(validity);
        }
        changed
    }

    /// Picking an option dirties it even if it was already selected. Peers
    /// deselected as a consequence retain their own dirty flags.
    pub(crate) fn pick_select_option(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        select: DomHandle,
        picked: DomHandle,
    ) -> bool {
        let previous = self.dom_host.select_selected_option_elements(select);
        for &peer in &previous {
            if peer != picked
                && let Some(element) = self.dom_host.element(peer)
                && element.selected()
            {
                self.write_option_selected_state(host_ptr, peer, false, element.selected_dirty());
            }
        }
        self.write_option_selected_state(host_ptr, picked, true, true);
        self.set_select_explicit_none(scope, host_ptr, select, false);
        if previous.as_slice() == [picked] {
            return false;
        }
        self.sync_selectedcontents_for_select_in_reaction_scope(scope, host_ptr, select);
        true
    }

    /// Apply a complete set of option states before notifying a select's listeners.
    /// Compare effective selection, since a single select can implicitly select
    /// its first option without an explicit selected state.
    pub(crate) fn apply_select_option_states(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        select: DomHandle,
        states: impl IntoIterator<Item = (DomHandle, bool)>,
    ) -> bool {
        let before = self.dom_host.select_selected_option_elements(select);
        let mut any_selected = false;
        for (option, selected) in states {
            any_selected |= selected;
            self.write_option_selected_state(host_ptr, option, selected, true);
        }
        self.set_select_explicit_none(scope, host_ptr, select, !any_selected);
        if before == self.dom_host.select_selected_option_elements(select) {
            return false;
        }
        // Clone the final option only once, including its custom element reactions.
        self.sync_selectedcontents_for_select_in_reaction_scope(scope, host_ptr, select);
        true
    }

    pub(crate) fn set_select_selected_index(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        index: i32,
    ) {
        let options = self.dom_host.select_option_elements(handle);
        let target = usize::try_from(index)
            .ok()
            .and_then(|index| options.get(index))
            .copied();
        for option in options {
            if Some(option) == target {
                self.set_selected_state(scope, host_ptr, option, true);
            } else if let Some(element) = self.dom_host.node(option).and_then(Node::as_element)
                && element.selected()
            {
                let dirty = element.selected_dirty();
                self.set_selected_state_with_dirty(scope, host_ptr, option, false, dirty);
            }
        }
        self.set_select_explicit_none(scope, host_ptr, handle, target.is_none());
        let _ = self.sync_selectedcontents_for_select_in_reaction_scope(scope, host_ptr, handle);
    }

    pub(crate) fn set_select_value(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        value: impl Into<DomStringValue>,
    ) -> bool {
        let changed = self.dom_host.set_select_value(handle, value);
        self.sync_selectedcontents_for_select_in_reaction_scope(scope, host_ptr, handle) || changed
    }

    pub(crate) fn set_script_async(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        is_async: bool,
    ) -> bool {
        let state_changed = self.dom_host.set_script_force_async(handle, is_async);
        let attribute_changed =
            self.set_boolean_attribute(scope, host_ptr, handle, "async", is_async);
        state_changed || attribute_changed
    }

    pub(super) fn apply_runtime_mutation_effects(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        effects: DomMutationEffects,
        options: RuntimeMutationOptions,
    ) -> bool {
        self.apply_runtime_mutation_effects_with_prepublished_removals(
            scope,
            host_ptr,
            effects,
            options,
            Vec::new(),
        )
    }

    fn apply_runtime_mutation_effects_with_prepublished_removals(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        effects: DomMutationEffects,
        options: RuntimeMutationOptions,
        prepublished_removals: Vec<devtools_mutations::DevToolsDomPrepublishedRemoval>,
    ) -> bool {
        let result = self.apply_runtime_mutation_effects_before_runtime_followups(
            scope,
            host_ptr,
            effects,
            options,
            prepublished_removals,
        );
        finish_runtime_mutation_effects(self, scope, host_ptr, result)
    }

    pub(super) fn apply_runtime_mutation_effects_before_runtime_followups(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        effects: DomMutationEffects,
        options: RuntimeMutationOptions,
        prepublished_removals: Vec<devtools_mutations::DevToolsDomPrepublishedRemoval>,
    ) -> RuntimeMutationApplyResult {
        let changed_text_controls =
            unsafe { &mut *host_ptr }.reconcile_text_control_selection_dom_mutations(&effects);
        self.apply_base_url_csp_mutation_steps(scope, host_ptr, &effects);
        let mut result = apply_runtime_mutation_effects_to_dom_host(
            &mut self.mutations,
            self.script_lifecycle.scripts_mut(),
            scope,
            host_ptr,
            &mut self.dom_host,
            effects,
            options,
        );
        result.changed_text_controls = changed_text_controls;
        devtools_mutations::attach_prepublished_removals(
            &mut result.devtools_dom_mutations,
            prepublished_removals,
        );
        result
    }
}

#[derive(Default)]
struct StyleMutationTargets<'a> {
    attributes: &'a [DomHandle],
    inserted_meta_elements: &'a [DomHandle],
    connected_roots: &'a [DomHandle],
}

pub(crate) struct RuntimeMutationApplyResult {
    changed: bool,
    source: crate::mutation_coordinator::DomMutationSource,
    document_followups_deferred_to_parser_owner: bool,
    meta_refresh_candidates: Vec<super::meta_refresh::MetaRefreshMutationCandidate>,
    devtools_dom_mutations: Vec<super::devtools_mutations::DevToolsDomMutationFact>,
    runtime_script_start_candidates: Vec<crate::mutation_coordinator::RuntimeScriptStartCandidate>,
    removed_open_popovers: Vec<DomHandle>,
    svg_use_mutations: super::svg_use::SvgUseMutations,
    disconnected_svg_use_roots: Vec<DomHandle>,
    changed_slots: Vec<DomHandle>,
    stylesheet_owner_changes: Vec<crate::dom::native::DomStylesheetOwnerChange>,
    inline_style_attribute_csp_mutations: Vec<DomHandle>,
    inserted_meta_elements: SmallVec<[DomHandle; 1]>,
    connected_style_csp_roots: SmallVec<[DomHandle; 1]>,
    changed_text_controls: Vec<(DomHandle, bool)>,
    selectedcontent_updates: Vec<DomHandle>,
    option_selectedness_changes: Vec<DomHandle>,
    radio_checkedness_changes: Vec<DomHandle>,
    media_selection_resumes: Vec<DomHandle>,
    svg_list_attribute_projections: Vec<context_bootstrap::svg_runtime::SvgListAttributeProjection>,
    svg_animation_documents: Vec<DomHandle>,
}

impl RuntimeMutationApplyResult {
    pub(super) fn did_change(&self) -> bool {
        self.changed
    }
}

/// Consumes runtime/V8 followups only after the low-level mutation function
/// has returned and released all mutable `DomHost` and coordinator borrows.
pub(super) fn finish_runtime_mutation_effects(
    runtime: &mut DocumentRuntime,
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    mut result: RuntimeMutationApplyResult,
) -> bool {
    // An opening participates in CloseWatcher grouping before the mutation
    // can run script or enqueue post-connection work.
    let dialog_changes = runtime.dom_host.take_dialog_opening_changes();
    unsafe { &mut *host_ptr }.apply_dialog_opening_changes(dialog_changes);
    runtime.finish_stylesheet_mutation_effects(scope, host_ptr, &mut result);
    let RuntimeMutationApplyResult {
        changed,
        source,
        document_followups_deferred_to_parser_owner,
        meta_refresh_candidates,
        devtools_dom_mutations,
        runtime_script_start_candidates,
        removed_open_popovers,
        svg_use_mutations,
        disconnected_svg_use_roots,
        changed_slots,
        changed_text_controls,
        selectedcontent_updates,
        option_selectedness_changes,
        radio_checkedness_changes,
        media_selection_resumes,
        svg_list_attribute_projections,
        svg_animation_documents,
        ..
    } = result;

    for handle in media_selection_resumes {
        crate::native_bridge::element::queue_media_load_if_needed(scope, host_ptr, handle);
    }

    for document in svg_animation_documents {
        let host = unsafe { &mut *host_ptr };
        // Parser-inserted listeners can receive an event before the clock
        // starts. Only the rendering update waits for Document completion.
        host.refresh_svg_eventbase_listeners(document);
        if !document_followups_deferred_to_parser_owner
            && host.document_ready_state_for_handle(document) == "complete"
        {
            host.queue_svg_animation_document_update(document);
        }
    }

    context_bootstrap::svg_runtime::apply_svg_list_attribute_projections(
        scope,
        svg_list_attribute_projections,
    );

    for (control, selection_changed) in changed_text_controls {
        crate::native_bridge::element::restore_focused_text_control_selection(
            scope, host_ptr, control,
        );
        if selection_changed || unsafe { &*host_ptr }.active_element_handle() == Some(control) {
            crate::native_bridge::element::queue_text_control_selection_change_event(
                scope, host_ptr, control,
            );
        }
    }

    runtime.queue_devtools_dom_mutations(devtools_dom_mutations);
    unsafe { &mut *host_ptr }.retire_disconnected_svg_use_clients(disconnected_svg_use_roots);
    for handle in runtime.reconcile_svg_use_mutations(svg_use_mutations) {
        unsafe { &*host_ptr }.retire_computed_style_for_inactive_handle(handle);
    }

    for option in option_selectedness_changes {
        unsafe { &mut *host_ptr }.note_element_state_style_activity_with_old_state(
            option,
            StyloElementState::CHECKED,
            None,
        );
        if let Some(select) = runtime.dom_host().option_nearest_ancestor_select(option)
            && runtime.is_multiple_select(select)
        {
            runtime.sync_multiselect_option_clones(host_ptr, select, Some(option));
        }
    }
    for radio in radio_checkedness_changes {
        unsafe { &mut *host_ptr }.note_element_state_style_activity_with_old_state(
            radio,
            StyloElementState::CHECKED
                | StyloElementState::INDETERMINATE
                | StyloElementState::VALIDITY_STATES,
            None,
        );
    }
    for select in selectedcontent_updates {
        let mut validity_impacts = vec![(select, StyloElementState::VALIDITY_STATES)];
        runtime.push_validity_container_impacts(select, &mut validity_impacts);
        for (element, state) in validity_impacts {
            unsafe { &mut *host_ptr }
                .note_element_state_style_activity_with_old_state(element, state, None);
        }
        // apply_parser_mutation_effects clones the options on the parser's
        // reaction queue when a multiple select finishes parsing.
        if source == crate::mutation_coordinator::DomMutationSource::ParserTreeSink
            && runtime.is_multiple_select(select)
        {
            continue;
        }
        let _ = runtime.rebuild_selectedcontents_in_reaction_scope(scope, host_ptr, select);
    }

    if !document_followups_deferred_to_parser_owner {
        runtime.finish_meta_refresh_mutation_candidates(scope, host_ptr, meta_refresh_candidates);
    }

    for candidate in runtime_script_start_candidates {
        finish_runtime_script_start_candidate(runtime, scope, host_ptr, candidate);
    }

    // Native removal already hid these popovers. Clean up their stack entries.
    for popover in removed_open_popovers {
        crate::native_bridge::element::remove_popover_stack_entry(scope, host_ptr, popover);
    }
    unsafe { &mut *host_ptr }.queue_slotchange_events(scope, &changed_slots);

    runtime.apply_pending_stylesheet_source_css_projections(scope, host_ptr);
    changed
}

impl DocumentRuntime {
    fn finish_stylesheet_mutation_effects(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        result: &mut RuntimeMutationApplyResult,
    ) {
        if !result.changed || result.document_followups_deferred_to_parser_owner {
            return;
        }
        let stylesheet_owner_changes = std::mem::take(&mut result.stylesheet_owner_changes);
        let attribute_mutations = std::mem::take(&mut result.inline_style_attribute_csp_mutations);
        let connected_roots = std::mem::take(&mut result.connected_style_csp_roots);
        self.finish_stylesheet_owner_changes(
            scope,
            host_ptr,
            result.source,
            &stylesheet_owner_changes,
            StyleMutationTargets {
                attributes: &attribute_mutations,
                inserted_meta_elements: &std::mem::take(&mut result.inserted_meta_elements),
                connected_roots: &connected_roots,
            },
        );
    }

    fn finish_stylesheet_owner_changes(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        source: crate::mutation_coordinator::DomMutationSource,
        stylesheet_owner_changes: &[crate::dom::native::DomStylesheetOwnerChange],
        targets: StyleMutationTargets<'_>,
    ) {
        if stylesheet_owner_changes.is_empty()
            && targets.attributes.is_empty()
            && targets.inserted_meta_elements.is_empty()
            && targets.connected_roots.is_empty()
        {
            return;
        }
        self.apply_style_csp_mutation_followups(
            host_ptr,
            targets.attributes.iter().copied(),
            targets.inserted_meta_elements,
            targets.connected_roots,
            stylesheet_owner_changes,
        );
        self.apply_pending_stylesheet_source_css_projections(scope, host_ptr);
        if stylesheet_owner_changes.is_empty() {
            return;
        }

        // Capture request metadata while the initiating Window is available.
        let sources = stylesheet_owner_changes
            .iter()
            .map(|change| {
                let owner = change.owner();
                self.process_declarative_css_module(scope, host_ptr, owner);
                (
                    owner,
                    self.capture_connected_style_request_source(
                        scope,
                        unsafe { &mut *host_ptr },
                        owner,
                        source,
                    ),
                )
            })
            .collect::<HashMap<_, _>>();
        let mut prime_result = self.prime_stylesheet_owner_runtime_changes(
            host_ptr,
            stylesheet_owner_changes,
            &sources,
        );
        crate::native_bridge::document::apply_stylesheet_owner_css_projections(
            scope,
            unsafe { &*host_ptr },
            stylesheet_owner_changes,
        );
        let completed_clients = prime_result.take_completed_stylesheet_clients();
        self.settle_stylesheet_link_clients_in_current_scope(scope, host_ptr, completed_clients);
        self.start_connected_modulepreloads_in_current_scope(scope, host_ptr, &mut prime_result);
        self.pending_connected_style_load_prime_result
            .extend(prime_result);
    }

    pub(super) fn prime_stylesheet_owner_runtime_changes(
        &mut self,
        host_ptr: *mut PageScriptHost,
        stylesheet_owner_changes: &[crate::dom::native::DomStylesheetOwnerChange],
        sources: &HashMap<DomHandle, super::stylesheet_runtime::ConnectedStyleRequestSource>,
    ) -> ConnectedStyleLoadPrimeResult {
        let mut prime_result = ConnectedStyleLoadPrimeResult::default();
        let prepared_owner_changes =
            self.prepare_stylesheet_owner_runtime_changes(stylesheet_owner_changes, sources);
        let (canceled_load_event_bindings, prepared_owner_changes) =
            prepared_owner_changes.into_parts();
        let changed_documents =
            unsafe { &mut *host_ptr }.settle_revoked_stylesheet_loads(canceled_load_event_bindings);
        for prepared_owner_change in prepared_owner_changes {
            let owner = prepared_owner_change.owner();
            if !self.dom_host.is_connected(owner)
                && self.dom_host.is_inline_style_sheet_owner(owner)
            {
                self.queue_windowless_style_event(unsafe { &*host_ptr }, owner);
                continue;
            }
            if let Some(input) =
                unsafe { &*host_ptr }.child_parser_stylesheet_input_after_mutation(owner)
            {
                self.discover_child_parser_stylesheet_input(host_ptr, &input);
            }
            if let Some(url) = prepared_owner_change.cached_linked_stylesheet_url() {
                let _ = unsafe { &mut *host_ptr }
                    .install_cached_linked_stylesheet_for_owner(owner, url);
            }
            let prepared_loads = self.prepare_connected_style_loads(owner, false);
            for mut prepared_load in prepared_loads {
                debug_assert_eq!(prepared_load.owner(), owner);
                if let Some(source) = sources.get(&owner) {
                    prepared_load.set_request_source(source.clone());
                }
                prime_result
                    .extend(self.commit_prepared_connected_style_load(host_ptr, prepared_load));
            }
        }
        for owner in changed_documents {
            unsafe { &mut *host_ptr }.stylesheet_blockers_changed(owner, true);
        }
        prime_result
    }
}

impl DocumentRuntime {
    pub(crate) fn parser_script_parent_for_preparation(
        &self,
        effects: &DomMutationEffects,
    ) -> Option<DomHandle> {
        // The parser prepares its own scripts at their end tags. It can also
        // insert into a dynamic script, e.g. after a table has been moved.
        let parent = effects
            .scripts()
            .prepare_triggers()
            .iter()
            .find(|trigger| {
                trigger.kind() == moli_dom::native::ScriptPrepareTriggerKind::ChildInsertion
            })?
            .handle();
        self.mutations
            .collect_connected_script_start_candidate(&self.dom_host, parent)?;
        self.dom_host
            .is_connected_to_document(parent)
            .then_some(parent)
    }

    pub(crate) fn prepare_script_after_parser_child_insertion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        script: DomHandle,
    ) {
        if let Some(candidate) = self
            .mutations
            .collect_connected_script_start_candidate(&self.dom_host, script)
        {
            finish_runtime_script_start_candidate(self, scope, host_ptr, candidate);
        }
    }
}

pub(super) fn finish_runtime_script_start_candidate(
    runtime: &mut DocumentRuntime,
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    candidate: crate::mutation_coordinator::RuntimeScriptStartCandidate,
) {
    let node = candidate.into_node();
    let Some(owner_document_handle) = runtime.dom_host.owner_document_handle(node) else {
        return;
    };
    if owner_document_handle != runtime.dom_host.document_handle() {
        start_connected_child_document_script(
            runtime,
            scope,
            host_ptr,
            node,
            owner_document_handle,
        );
        return;
    }
    let wrapper = unsafe { &mut *host_ptr }
        .native_bridge_mut()
        .wrap_handle(scope, host_ptr, node);
    let Some(wrapper) = wrapper else {
        return;
    };

    let host_script_handle = native_bridge::object_string_property(scope, wrapper, "__moliHandle")
        .unwrap_or_else(|| {
            let handle = format!("dynamic-script-native-{}", node.index());
            if let Some(value) = v8::String::new(scope, &handle) {
                let key = v8str(scope, "__moliHandle");
                let _ = wrapper.define_own_property(
                    scope,
                    key.into(),
                    value.into(),
                    v8::PropertyAttribute::DONT_ENUM,
                );
            }
            handle
        });
    match unsafe { &mut *host_ptr }.plan_and_commit_current_main_runtime_script_start(
        scope,
        runtime,
        node,
        &host_script_handle,
    ) {
        Ok(Some(committed)) => {
            execute_committed_inline_classic_script(runtime, scope, host_ptr, committed);
        }
        Ok(None) => {}
        Err(message) => {
            if let Some(message) = v8::String::new(scope, &message) {
                let exception = v8::Exception::error(scope, message);
                scope.throw_exception(exception);
            }
        }
    }
}

fn start_connected_child_document_script(
    runtime: &mut DocumentRuntime,
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    node: DomHandle,
    owner_document_handle: DomHandle,
) {
    use crate::host::{
        RuntimeScriptStartDecision, ScriptElementLoader, ScriptElementLoaderOptions,
    };
    let (preparation, decision) = ScriptElementLoader::prepare(
        &mut runtime.dom_host,
        node,
        ScriptElementLoaderOptions::with_scripting_enabled(
            unsafe { &*host_ptr }.document_scripting_enabled(owner_document_handle),
        ),
    )
    .into_parts();
    let resource_initiator = crate::context_bootstrap::ResourceTimingInitiator::capture_window(
        scope,
        unsafe { &mut *host_ptr },
        None,
    );
    let preparation =
        preparation.with_resource_timing_initiator(resource_initiator.as_str().to_owned());
    match decision {
        RuntimeScriptStartDecision::Skip { commit_start, .. } => {
            if commit_start {
                let _ = runtime.dom_host.set_script_already_started(node, true);
            }
        }
        RuntimeScriptStartDecision::ExecuteInlineClassic { source } => {
            if let Err(error) = unsafe { &mut *host_ptr }
                .execute_document_dynamic_inline_classic_script_on_current_stack(
                    scope,
                    owner_document_handle,
                    node,
                    source,
                    preparation.into_fetch_metadata(),
                )
            {
                // Script exceptions are reported in the child Window. They do
                // not escape from the DOM operation that inserted the element.
                tracing::debug!(%error, "child dynamic inline classic script failed");
            }
        }
        RuntimeScriptStartDecision::Queue {
            source,
            kind,
            mode,
            source_kind,
        } => {
            PageScriptHost::queue_child_dynamic_document_script(
                scope,
                host_ptr,
                owner_document_handle,
                node,
                |position| {
                    crate::host::build_runtime_prepared_script(
                        &preparation,
                        node,
                        position,
                        None,
                        &source,
                        source_kind,
                        kind,
                        mode,
                    )
                },
            );
        }
        RuntimeScriptStartDecision::RejectExternalImportMap
        | RuntimeScriptStartDecision::QueueFailed { .. } => {
            // Preparation is terminal even if src is changed again before the
            // queued error event runs.
            let _ = runtime.dom_host.set_script_already_started(node, true);
            if !unsafe { &mut *host_ptr }.queue_script_preparation_error(scope, node) {
                tracing::debug!(
                    node = ?node,
                    owner_document_handle = ?owner_document_handle,
                    "child script preparation error route rejected the element task"
                );
            }
        }
        RuntimeScriptStartDecision::RegisterImportMap { source } => {
            PageScriptHost::register_child_dynamic_document_import_map(
                scope,
                host_ptr,
                owner_document_handle,
                node,
                preparation,
                source,
            );
        }
    }
}

fn execute_committed_inline_classic_script(
    runtime: &mut DocumentRuntime,
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    committed: crate::host::CommittedInlineClassicScript,
) {
    let (node, host_script_handle, source, fetch_metadata) = committed.into_parts();
    // An inserted script executes in its Document's main world, including
    // when a child or isolated world performed the insertion.
    let default_context = unsafe { &*host_ptr }
        .page_default_context(scope)
        .expect("top-level inline script execution requires the page main-world context");
    let scope = &mut v8::ContextScope::new(scope, default_context);
    let script_url = runtime.document_url().clone();
    let base_url = runtime
        .dom_host
        .document_base_url_for_handle(runtime.dom_host.document_handle())
        .unwrap_or_else(|| script_url.clone());
    let request = crate::content_security_policy::ContentSecurityPolicyScriptElementRequest {
        nonce: fetch_metadata.nonce.as_deref(),
        integrity: None,
        parser_inserted: false,
    };
    let Some(source) = crate::native_bridge::element::inline_script_source_for_execution(
        scope, host_ptr, node, &source, request,
    ) else {
        return;
    };
    // Parse errors are reported by running the classic script too. Keep
    // currentScript set through both compilation and synchronous error reporting,
    // and contain the exception so the inserting DOM operation can continue.
    unsafe { &mut *host_ptr }.push_current_inline_script(node);
    let run_result = crate::script_vm::execute_source_text_on_current_stack(
        scope,
        &source,
        Some(&script_url),
        Some(&base_url),
        0,
        Some(&fetch_metadata),
        true,
    );
    unsafe { &mut *host_ptr }.pop_current_inline_script(node);
    if let Err(error) = run_result {
        debug!(
            host_script_handle,
            %error,
            "dynamic inline classic script execution failed"
        );
    }
}

fn inline_style_attribute_targets(
    effects: &DomMutationEffects,
) -> impl Iterator<Item = DomHandle> + '_ {
    effects
        .style()
        .attribute_mutations()
        .iter()
        .filter(|mutation| {
            mutation.namespace().is_none() && mutation.local_name().eq_ignore_ascii_case("style")
        })
        .map(|mutation| mutation.target())
}

impl DocumentRuntime {
    /// Parser owners with no deferred runtime work can consume these facts
    /// directly. The ordinary mutation path retains them across callbacks.
    pub(crate) fn apply_parser_style_policy(
        &mut self,
        host_ptr: *mut PageScriptHost,
        effects: &DomMutationEffects,
    ) {
        if effects.did_change() {
            self.apply_style_csp_mutation_followups(
                host_ptr,
                inline_style_attribute_targets(effects),
                effects.tree().inserted_meta_elements(),
                effects.tree().connected_roots(),
                effects.stylesheet_owners().changes(),
            );
        }
    }
}

pub(super) fn prepare_runtime_mutation_effects(
    dom_host: &DomHost,
    events: &HostEventTargetRegistry,
    effects: &DomMutationEffects,
    options: RuntimeMutationOptions,
) -> RuntimeMutationApplyResult {
    let document_followups_deferred_to_parser_owner =
        options.defer_document_followups_to_parser_owner;
    let stylesheet_owner_changes = if document_followups_deferred_to_parser_owner {
        Vec::new()
    } else {
        effects.stylesheet_owners().changes().to_vec()
    };
    let meta_refresh_candidates = if document_followups_deferred_to_parser_owner {
        Vec::new()
    } else {
        super::meta_refresh::meta_refresh_navigations_from_mutation(dom_host, effects)
    };
    let inline_style_attribute_csp_mutations = inline_style_attribute_targets(effects)
        .filter(|&target| {
            dom_host
                .dom()
                .find_attribute(target, "style")
                .is_some_and(moli_dom::native::Attribute::style_needs_admission)
        })
        .collect();
    let devtools_dom_mutations =
        super::devtools_mutations::capture_devtools_dom_mutation_facts(dom_host, effects);
    RuntimeMutationApplyResult {
        changed: effects.did_change(),
        source: options.source,
        document_followups_deferred_to_parser_owner,
        meta_refresh_candidates,
        devtools_dom_mutations,
        runtime_script_start_candidates: Vec::new(),
        removed_open_popovers: effects.tree().removed_open_popovers().to_vec(),
        svg_use_mutations: super::svg_use::svg_use_mutations(dom_host, effects),
        disconnected_svg_use_roots: if dom_host.has_svg_use_candidates() {
            effects.tree().disconnected_roots().to_vec()
        } else {
            Vec::new()
        },
        changed_slots: effects.slots().changed_slots().to_vec(),
        stylesheet_owner_changes,
        inline_style_attribute_csp_mutations,
        inserted_meta_elements: SmallVec::from_slice(effects.tree().inserted_meta_elements()),
        connected_style_csp_roots: SmallVec::from_slice(effects.tree().connected_roots()),
        changed_text_controls: Vec::new(),
        selectedcontent_updates: effects.selectedcontent_updates().to_vec(),
        option_selectedness_changes: effects.style().option_selectedness_changes().to_vec(),
        radio_checkedness_changes: effects.style().radio_checkedness_changes().to_vec(),
        media_selection_resumes: Vec::new(),
        svg_list_attribute_projections: Vec::new(),
        svg_animation_documents: PageScriptHost::svg_animation_mutation_documents(
            dom_host,
            effects,
            |document| events.watches_svg_eventbase_references(document),
        ),
    }
}

pub(super) fn apply_runtime_mutation_effects_to_dom_host(
    mutations: &mut MutationCoordinator,
    scripts: &mut HostScriptScheduler,
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    dom_host: &mut DomHost,
    mut effects: DomMutationEffects,
    options: RuntimeMutationOptions,
) -> RuntimeMutationApplyResult {
    crate::native_bridge::document::editing_history::record_mutations(scope, dom_host, &effects);
    if options.state_preserving_move {
        effects.preserve_stylesheet_owner_state_on_move(dom_host);
    }
    let cpu_profile_enabled = moli_trace::cpu_profile_enabled();
    let total_started = cpu_profile_enabled.then(Instant::now);
    let preparation_started = cpu_profile_enabled.then(Instant::now);
    let mut result = prepare_runtime_mutation_effects(
        dom_host,
        &unsafe { &*host_ptr }.events,
        &effects,
        options,
    );
    result.media_selection_resumes =
        unsafe { &mut *host_ptr }.reconcile_media_source_mutations(&effects);
    // Collection only copies weak registrations and captured attribute values.
    // Project them into V8 after all mutable DOM borrows have been released.
    result.svg_list_attribute_projections =
        context_bootstrap::svg_runtime::collect_svg_list_attribute_projections(
            scope,
            host_ptr,
            effects.style().attribute_mutations(),
        );
    let preparation_us = preparation_started
        .map(|started| started.elapsed().as_micros())
        .unwrap_or_default();
    let started = dom_binding_timing_started();
    let mutation_result = mutations.apply(scope, host_ptr, dom_host, scripts, effects, options);
    if let Some(started) = total_started {
        let total_us = started.elapsed().as_micros();
        if total_us >= 500 {
            tracing::info!(
                target: "moli_cpu_profile",
                stage = "apply_runtime_mutation_effects",
                preparation_us,
                coordinator_us = total_us.saturating_sub(preparation_us),
                total_us,
            );
        }
    }
    record_dom_binding_timing("mutation.apply", started);
    result.changed = mutation_result.changed;
    result.runtime_script_start_candidates = mutation_result.runtime_script_start_candidates;
    result
}

fn should_dispatch_attribute_changed_for_set(
    changed: bool,
    old_value: Option<&str>,
    new_value: &str,
) -> bool {
    // DOM attribute setters still enqueue custom-element reactions when an
    // existing attribute is set to the same serialized value. This matches
    // Chromium and WPT custom-elements/reactions same-value expectations.
    changed || old_value == Some(new_value)
}

fn style_state_impact_for_attribute_mutation(
    host: &DomHost,
    handle: DomHandle,
    namespace: Option<&str>,
    name: &str,
) -> StyloElementState {
    if namespace.is_some() {
        return StyloElementState::empty();
    }
    let name = style_engine::normalized_style_attribute_name(host, handle, name);
    if name == "open" {
        if host.is_html_element_named(handle, "dialog") {
            return StyloElementState::OPEN | StyloElementState::MODAL;
        }
        if host.is_html_element_named(handle, "details") {
            return StyloElementState::OPEN;
        }
    }
    if matches!(name.as_str(), "command" | "commandfor") {
        if host.is_html_element_named(handle, "button") {
            return StyloElementState::DEFAULT | StyloElementState::VALIDITY_STATES;
        }
        if host.is_html_element_named(handle, "menuitem") {
            return StyloElementState::OPEN;
        }
    }
    if matches!(name.as_str(), "switch" | "defaultindeterminate")
        && host.is_html_element_named(handle, "input")
    {
        return StyloElementState::INDETERMINATE;
    }
    style_state_impact_for_attribute(&name)
}

fn style_state_impact_for_attribute(name: &str) -> StyloElementState {
    if name == "popover" {
        return StyloElementState::POPOVER_OPEN;
    }
    if name == "defaultchecked" {
        return StyloElementState::CHECKED | StyloElementState::DEFAULT;
    }
    if name == "checked" || name == "selected" {
        return StyloElementState::CHECKED
            | StyloElementState::DEFAULT
            | StyloElementState::VALIDITY_STATES;
    }
    if name == "disabled" {
        return StyloElementState::DISABLED
            | StyloElementState::ENABLED
            | StyloElementState::VALIDITY_STATES;
    }
    if name == "required" {
        return StyloElementState::REQUIRED
            | StyloElementState::OPTIONAL_
            | StyloElementState::VALIDITY_STATES;
    }
    if name == "readonly" {
        return StyloElementState::READONLY
            | StyloElementState::READWRITE
            | StyloElementState::INRANGE
            | StyloElementState::OUTOFRANGE
            | StyloElementState::VALIDITY_STATES;
    }
    if name == "contenteditable" {
        return StyloElementState::READONLY | StyloElementState::READWRITE;
    }
    if name == "placeholder" {
        return StyloElementState::PLACEHOLDER_SHOWN;
    }
    if name == "min" || name == "max" || name == "step" {
        return StyloElementState::INRANGE
            | StyloElementState::OUTOFRANGE
            | StyloElementState::VALIDITY_STATES;
    }
    if name == "pattern" {
        return StyloElementState::VALIDITY_STATES;
    }
    if name == "type" {
        return StyloElementState::DEFAULT
            | StyloElementState::CHECKED
            | StyloElementState::INDETERMINATE
            | StyloElementState::LTR
            | StyloElementState::PLACEHOLDER_SHOWN
            | StyloElementState::READONLY
            | StyloElementState::READWRITE
            | StyloElementState::REQUIRED
            | StyloElementState::RTL
            | StyloElementState::OPTIONAL_
            | StyloElementState::INRANGE
            | StyloElementState::OUTOFRANGE
            | StyloElementState::VALIDITY_STATES;
    }
    if name == "value" {
        return StyloElementState::PLACEHOLDER_SHOWN
            | StyloElementState::LTR
            | StyloElementState::RTL
            | StyloElementState::INRANGE
            | StyloElementState::OUTOFRANGE
            | StyloElementState::VALIDITY_STATES;
    }
    if name == "dir" {
        return StyloElementState::LTR
            | StyloElementState::RTL
            | StyloElementState::HAS_DIR_ATTR
            | StyloElementState::HAS_DIR_ATTR_LTR
            | StyloElementState::HAS_DIR_ATTR_RTL
            | StyloElementState::HAS_DIR_ATTR_LIKE_AUTO;
    }
    if name == "headingoffset" || name == "headingreset" {
        return StyloElementState::HEADING_LEVEL_BITS;
    }
    StyloElementState::empty()
}

fn push_state_impact(
    impacts: &mut Vec<(DomHandle, StyloElementState)>,
    handle: DomHandle,
    state: StyloElementState,
) {
    if let Some((_, existing_state)) = impacts
        .iter_mut()
        .find(|(existing_handle, _)| *existing_handle == handle)
    {
        *existing_state |= state;
    } else {
        impacts.push((handle, state));
    }
}

fn is_disableable_descendant_for_select(element: &Element) -> bool {
    matches!(element.local_name(), "option" | "optgroup")
}

fn is_disableable_descendant_for_optgroup(element: &Element) -> bool {
    element.local_name() == "option"
}

impl DocumentRuntime {
    fn note_inline_style_attribute_activity(
        &self,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        attribute_name: &str,
    ) {
        if attribute_name.eq_ignore_ascii_case("style") {
            unsafe { &mut *host_ptr }.note_element_inline_style_subtree_activity(handle);
        }
    }
}

fn dom_binding_timing_started() -> Option<Instant> {
    moli_trace::dom_binding_timing_enabled().then(Instant::now)
}

fn record_dom_binding_timing(op: &'static str, started: Option<Instant>) {
    if let Some(started) = started {
        moli_trace::record_dom_binding_operation(op, started.elapsed());
    }
}

fn attribute_operation_for_handle(
    dom_host: &DomHost,
    default_op: &'static str,
    handle: DomHandle,
    name: &str,
) -> &'static str {
    if !dom_host.is_html_element_named(handle, "script") {
        return default_op;
    }
    if name.eq_ignore_ascii_case("src") {
        "dom.setAttribute.scriptSrc"
    } else if name.eq_ignore_ascii_case("async") {
        "dom.setAttribute.scriptAsync"
    } else {
        default_op
    }
}

fn trace_resource_dom_mutation(
    dom_host: &DomHost,
    op: &str,
    handle: DomHandle,
    attr_name: Option<&str>,
    attr_value: Option<&str>,
) {
    let Some(element) = dom_host.node(handle).and_then(Node::as_element) else {
        return;
    };
    let local_name = element.local_name();
    let should_trace = matches!(local_name, "script" | "link" | "style")
        || attr_name.is_some_and(|name| matches!(name, "src" | "href" | "rel" | "as" | "type"));
    if !should_trace {
        return;
    }
    let src = element.attribute("src").unwrap_or_default();
    let href = element.attribute("href").unwrap_or_default();
    let rel = element.attribute("rel").unwrap_or_default();
    let value = attr_value.unwrap_or_default();
    debug!(
        %op,
        handle = ?handle,
        local_name,
        attr_name,
        attr_value = value,
        src,
        href,
        rel,
        "resource DOM mutation"
    );
}
