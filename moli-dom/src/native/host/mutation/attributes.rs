use std::sync::Arc;

use super::state::CheckedRadioFormOwner;
use super::*;
use crate::native::DomStringValue;
use crate::native::inline_style::{CssInlineStyleDeclarationState, CssomStyleAttribute};
use moli_html_input_type::InputType;

struct InputValueAttributeChange {
    previous: Option<Arc<DomStringValue>>,
    current: DomStringValue,
}

struct SelectAttributeChange {
    select: DomHandle,
    previous_selection: Option<DomHandle>,
    was_multiple: bool,
    option_selectedness: Option<(DomHandle, bool)>,
}

#[derive(Default)]
struct SlotAttributeMutationSnapshots {
    host_child_assignments: Vec<(DomHandle, Vec<DomHandle>)>,
    shadow_slot: Option<(DomHandle, String, Vec<DomHandle>)>,
    shadow_assignments: Vec<(DomHandle, Vec<DomHandle>)>,
}

impl SlotAttributeMutationSnapshots {
    fn record(self, host: &DomHost, effects: &mut DomMutationEffects, handle: DomHandle) {
        host.record_host_child_slot_changes_from_snapshots(effects, self.host_child_assignments);
        if let Some((shadow_root, prior_name, prior_assigned_nodes)) = self.shadow_slot {
            host.record_slot_assignment_changes_from_snapshots(effects, self.shadow_assignments);
            host.record_slot_changes_for_shadow_tree_slot_name_change(
                effects,
                shadow_root,
                handle,
                &prior_name,
                &prior_assigned_nodes,
            );
        }
    }
}

impl InputValueAttributeChange {
    fn record(self, effects: &mut DomMutationEffects, handle: DomHandle, records_enabled: bool) {
        effects.mark_attribute_change(
            handle,
            "value",
            None,
            self.previous,
            Some(Arc::new(self.current)),
            records_enabled,
        );
    }
}

struct AttributeBeforeMutation {
    local_name: String,
    namespace: Option<String>,
    prior_value: Option<Arc<DomStringValue>>,
}

impl DomHost {
    /// Tracks attributes consumed directly by layout, independently of CSS
    /// selectors and presentation hints. Inline style has its own tracked-input
    /// path. Foreign markup can also be serialized into an inline SVG scene.
    pub fn attribute_affects_native_layout(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        name: &str,
    ) -> bool {
        let Some(element) = self.node(handle).and_then(Node::as_element) else {
            return false;
        };
        if element.namespace() != "http://www.w3.org/1999/xhtml" {
            return namespace.is_some() || (name != "class" && !name.starts_with("data-"));
        }
        if matches!(
            name,
            "id" | "style" | "slot" | "popover" | "contenteditable"
        ) {
            return true;
        }
        match element.local_name() {
            "a" => matches!(name, "href" | "name"),
            "base" => name == "href",
            // Renaming a meta element can also remove the document's color scheme.
            "meta" => namespace.is_none() && matches!(name, "name" | "content"),
            "slot" => name == "name",
            "details" => matches!(name, "open" | "name"),
            "dialog" => name == "open",
            "ol" | "ul" | "menu" => matches!(name, "start" | "reversed"),
            "li" => name == "value",
            "td" | "th" => matches!(name, "colspan" | "rowspan"),
            "col" | "colgroup" => name == "span",
            "input" | "textarea" | "select" | "button" | "option" | "optgroup" | "fieldset"
            | "legend" | "output" | "progress" | "meter" => matches!(
                name,
                "type"
                    | "value"
                    | "placeholder"
                    | "size"
                    | "cols"
                    | "rows"
                    | "disabled"
                    | "multiple"
                    | "checked"
                    | "selected"
                    | "label"
                    | "name"
                    | "form"
                    | "list"
                    | "min"
                    | "max"
                    | "step"
                    | "low"
                    | "high"
                    | "optimum"
                    | "width"
                    | "height"
                    | "src"
            ),
            "iframe" | "frame" => {
                matches!(
                    name,
                    "width" | "height" | "scrolling" | "src" | "srcdoc" | "name"
                )
            }
            "canvas" => matches!(name, "width" | "height"),
            "img" if namespace.is_none() && matches!(name, "alt" | "title") => true,
            "img" | "source" => {
                matches!(
                    name,
                    "width" | "height" | "src" | "srcset" | "sizes" | "media" | "type"
                )
            }
            "audio" | "video" => matches!(name, "width" | "height" | "src" | "poster" | "controls"),
            "embed" | "object" => matches!(name, "width" | "height" | "src" | "data" | "type"),
            _ => false,
        }
    }

    fn record_attribute_mutation(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) {
        if namespace.is_none() && local_name == "form" {
            self.record_named_index_candidate(handle);
        }
        let affects_native_layout =
            self.attribute_affects_native_layout(handle, namespace, local_name);
        let change = if namespace.is_none() && local_name == "style" {
            LayoutInputChange::Style
        } else {
            LayoutInputChange::Native(LayoutTargetChange::Node)
        };
        self.record_mutation_with_layout_input(
            MutationScope::QueryState,
            affects_native_layout.then_some(handle),
            change,
        );
    }

    fn qualified_attribute_before_mutation(
        &self,
        handle: DomHandle,
        name: &str,
    ) -> Option<AttributeBeforeMutation> {
        let normalized_name = self.dom.normalized_attribute_name(handle, name)?;
        let attribute = self
            .node(handle)
            .and_then(Node::as_element)
            .and_then(|element| element.find_attribute_by_qualified_name(&normalized_name));
        Some(match attribute {
            Some(attribute) => AttributeBeforeMutation {
                local_name: attribute.local_name().to_owned(),
                namespace: (!attribute.namespace().is_empty())
                    .then(|| attribute.namespace().to_owned()),
                prior_value: self
                    .dom
                    .get_attribute_dom_string_value(handle, name)
                    .map(Arc::new),
            },
            None => AttributeBeforeMutation {
                local_name: normalized_name,
                namespace: None,
                prior_value: None,
            },
        })
    }

    /// Commit the node's CSSOM source. Exact text is supplied when attribute
    /// consumers need historical values or attribute mutation facts.
    pub fn set_cssom_style_attribute(
        &mut self,
        handle: DomHandle,
        source: Box<CssomStyleAttribute>,
        text: Option<&str>,
    ) -> DomAttributeMutationOutcome {
        let before = text.map(|_| AttributeBeforeMutation {
            local_name: "style".to_owned(),
            namespace: None,
            prior_value: self
                .dom
                .get_attribute_ns_dom_string_value(handle, None, "style")
                .map(Arc::new),
        });
        let Some(element) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
        else {
            return DomAttributeMutationOutcome::default();
        };
        let old_value = before
            .as_ref()
            .and_then(|attribute| attribute.prior_value.clone());
        let new_value = text.map(|text| Arc::new(DomStringValue::from(text)));
        element.set_cssom_style_attribute(source);
        let exact = before.zip(new_value.clone());
        let effects = if let Some((before, value)) = exact.as_ref()
            && old_value.as_ref() == Some(value)
        {
            self.same_value_attribute_effects(
                handle,
                &before.local_name,
                before.namespace.as_deref(),
                old_value.clone(),
                value.clone(),
                self.mutation_records_enabled(),
            )
        } else {
            self.cssom_style_attribute_effects(handle, exact)
        };
        DomAttributeMutationOutcome::new(effects, old_value, new_value)
    }

    pub fn edit_cssom_style_attribute(
        &mut self,
        handle: DomHandle,
        edit: impl FnOnce(&mut CssInlineStyleDeclarationState) -> bool,
    ) -> DomMutationEffects {
        let changed = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .is_some_and(|element| element.edit_cssom_style_attribute(edit));
        if changed {
            return self.cssom_style_attribute_effects(handle, None);
        }
        DomMutationEffects::default()
    }

    /// Resolve the pending style write without mutating its DOM text or
    /// emitting an additional attribute mutation.
    pub fn finish_inline_style_admission(&mut self, handle: DomHandle, allowed: bool) -> bool {
        self.node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
            .and_then(Element::style_attribute_mut)
            .is_some_and(|attribute| attribute.finish_style_admission(allowed))
    }

    /// Install a declaration source with the same text as the committed attribute.
    pub fn replace_style_attribute_source(
        &mut self,
        handle: DomHandle,
        source: Box<CssomStyleAttribute>,
    ) {
        if let Some(element) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
        {
            element.replace_style_attribute_source(source);
        }
    }

    fn cssom_style_attribute_effects(
        &self,
        handle: DomHandle,
        exact: Option<(AttributeBeforeMutation, Arc<DomStringValue>)>,
    ) -> DomMutationEffects {
        let (name, namespace) = exact.as_ref().map_or(("style", None), |(attribute, _)| {
            (
                attribute.local_name.as_str(),
                attribute.namespace.as_deref(),
            )
        });
        self.record_attribute_mutation(handle, namespace, name);
        let mut effects = self.node_update_effects(handle);
        let records_enabled = self.mutation_records_enabled();
        if let Some((before, value)) = exact {
            self.mark_stylesheet_owner_attribute_change(
                &mut effects,
                handle,
                before.namespace.as_deref(),
                &before.local_name,
            );
            effects.mark_attribute_change(
                handle,
                &before.local_name,
                before.namespace.as_deref(),
                before.prior_value,
                Some(value),
                records_enabled,
            );
        } else if records_enabled {
            effects.queue_attribute_mutation_record(handle, "style", None, None, None);
        }
        effects
    }

    pub fn internals_element_reference_handles(
        &self,
        owner: DomHandle,
        attribute: &str,
    ) -> Option<Vec<DomHandle>> {
        let root = self.shadow_including_root_handle(owner)?;
        let references = self
            .node(owner)?
            .as_element()?
            .internals_element_references(attribute)?;
        Some(
            references
                .iter()
                .copied()
                .filter(|&candidate| self.shadow_including_root_handle(candidate) == Some(root))
                .collect(),
        )
    }

    pub fn set_internals_element_references(
        &mut self,
        owner: DomHandle,
        attribute: &str,
        references: Option<Vec<DomHandle>>,
    ) {
        if let Some(element) = self
            .node_mut(owner)
            .and_then(|node| node.data_mut().as_element_mut())
        {
            element.set_internals_element_references(attribute, references);
        }
    }

    fn slot_attribute_mutation_snapshots(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
        prior_value: Option<&str>,
        value: &str,
    ) -> SlotAttributeMutationSnapshots {
        if namespace.is_some_and(|namespace| !namespace.is_empty()) {
            return SlotAttributeMutationSnapshots::default();
        }
        let host_child_assignments = if local_name == "slot" {
            self.parent_node(handle)
                .map(|parent| {
                    self.slot_assignment_snapshots_for_host_child_names(
                        parent,
                        handle,
                        &[prior_value.unwrap_or_default(), value],
                    )
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let shadow_slot = self.shadow_tree_slot_name_change(handle, local_name);
        let shadow_assignments = shadow_slot
            .as_ref()
            .map(|(shadow_root, prior_name, _)| {
                self.slot_assignment_snapshots_for_shadow_slot_names(
                    *shadow_root,
                    &[prior_name, value],
                )
            })
            .unwrap_or_default();
        SlotAttributeMutationSnapshots {
            host_child_assignments,
            shadow_slot,
            shadow_assignments,
        }
    }

    fn input_type_value_attribute_change(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
        value: Option<&str>,
    ) -> Option<InputValueAttributeChange> {
        if namespace.is_some_and(|namespace| !namespace.is_empty()) || local_name != "type" {
            return None;
        }
        let element = self.node(handle)?.as_element()?;
        let current = element.input_type_change_value_attribute(
            element.input_type(),
            InputType::from_attribute_value(value),
        )?;
        Some(InputValueAttributeChange {
            previous: self
                .dom
                .get_attribute_ns_dom_string_value(handle, None, "value")
                .map(Arc::new),
            current,
        })
    }

    pub fn explicit_element_references(
        &self,
        handle: DomHandle,
        attribute: &str,
    ) -> Option<Vec<DomHandle>> {
        self.node(handle)?
            .as_element()?
            .explicit_element_references(attribute)
            .map(<[DomHandle]>::to_vec)
    }

    pub fn set_explicit_element_references(
        &mut self,
        handle: DomHandle,
        attribute: &str,
        references: Vec<DomHandle>,
    ) -> bool {
        let Some(element) = self
            .node_mut(handle)
            .and_then(|node| node.data_mut().as_element_mut())
        else {
            return false;
        };
        element.set_explicit_element_references(attribute, references);
        true
    }

    /// Read a content attribute. DOM methods taking a qualified name use
    /// `attribute_by_qualified_name` instead.
    pub fn get_attribute(&self, handle: DomHandle, local_name: &str) -> Option<String> {
        self.dom.get_attribute(handle, local_name)
    }

    pub fn has_attribute(&self, handle: DomHandle, local_name: &str) -> bool {
        self.dom.has_attribute(handle, local_name)
    }

    pub fn attribute_by_qualified_name(&self, handle: DomHandle, name: &str) -> Option<&str> {
        self.dom
            .find_attribute_by_qualified_name(handle, name)
            .map(|attribute| attribute.value())
    }

    pub fn has_attribute_by_qualified_name(&self, handle: DomHandle, name: &str) -> bool {
        self.dom
            .find_attribute_by_qualified_name(handle, name)
            .is_some()
    }

    pub fn get_attribute_utf16_units(&self, handle: DomHandle, name: &str) -> Option<Vec<u16>> {
        self.dom.get_attribute_utf16_units(handle, name)
    }

    pub fn get_attribute_ns_utf16_units(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) -> Option<Vec<u16>> {
        self.dom
            .get_attribute_ns_utf16_units(handle, namespace, local_name)
    }

    pub fn get_attribute_ns(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) -> Option<String> {
        self.dom.get_attribute_ns(handle, namespace, local_name)
    }

    pub fn has_attribute_ns(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) -> bool {
        self.dom.has_attribute_ns(handle, namespace, local_name)
    }

    pub fn set_attribute(&mut self, handle: DomHandle, name: &str, value: &str) -> bool {
        self.set_attribute_effects(handle, name, value).did_change()
    }

    pub fn set_attribute_utf16_units(
        &mut self,
        handle: DomHandle,
        name: &str,
        value: &str,
        units: Vec<u16>,
    ) -> bool {
        self.set_attribute_utf16_units_effects(handle, name, value, units)
            .did_change()
    }

    pub fn set_attribute_ns(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        value: &str,
    ) -> bool {
        self.set_attribute_ns_effects(handle, namespace, prefix, local_name, local_name, value)
            .did_change()
    }

    // Scripted mutations consume the outcome themselves so beforetoggle
    // can observe the open popover. Native callers have no event dispatch.
    fn finish_native_attribute_change(
        &mut self,
        outcome: DomAttributeMutationOutcome,
    ) -> DomMutationEffects {
        let mut effects = outcome.into_effects();
        if let Some(change) = effects.style().attribute_mutations().first()
            && change.namespace().is_none()
            && change.local_name() == "popover"
            && let Some(element) = self.element(change.target())
            && element.popover_open()
            && element.popover_state_for_attribute(change.old_value())
                != element.popover_state_for_attribute(change.new_value())
        {
            effects.merge(self.set_popover_open(change.target(), false));
        }
        effects
    }

    pub fn set_attribute_effects(
        &mut self,
        handle: DomHandle,
        name: &str,
        value: &str,
    ) -> DomMutationEffects {
        let outcome = self.set_attribute_mutation_outcome(handle, name, value);
        self.finish_native_attribute_change(outcome)
    }

    pub fn set_attribute_mutation_outcome(
        &mut self,
        handle: DomHandle,
        name: &str,
        value: &str,
    ) -> DomAttributeMutationOutcome {
        self.mutate_qualified_attribute(handle, name, Some(value), None)
    }

    pub fn set_attribute_utf16_units_effects(
        &mut self,
        handle: DomHandle,
        name: &str,
        value: &str,
        units: Vec<u16>,
    ) -> DomMutationEffects {
        let outcome = self.set_attribute_utf16_units_mutation_outcome(handle, name, value, units);
        self.finish_native_attribute_change(outcome)
    }

    pub fn set_attribute_utf16_units_mutation_outcome(
        &mut self,
        handle: DomHandle,
        name: &str,
        value: &str,
        units: Vec<u16>,
    ) -> DomAttributeMutationOutcome {
        self.mutate_qualified_attribute(handle, name, Some(value), Some(units))
    }

    fn attribute_mutation_value(value: &str, units: Option<&[u16]>) -> Arc<DomStringValue> {
        Arc::new(units.map_or_else(|| DomStringValue::from(value), DomStringValue::from_utf16))
    }

    fn mutate_qualified_attribute(
        &mut self,
        handle: DomHandle,
        name: &str,
        value: Option<&str>,
        units: Option<Vec<u16>>,
    ) -> DomAttributeMutationOutcome {
        let Some(AttributeBeforeMutation {
            local_name,
            namespace,
            prior_value,
        }) = self.qualified_attribute_before_mutation(handle, name)
        else {
            return DomAttributeMutationOutcome::default();
        };
        self.mutate_attribute(
            handle,
            namespace.as_deref(),
            &local_name,
            prior_value,
            value.map(|value| Self::attribute_mutation_value(value, units.as_deref())),
            |dom| match (value, units) {
                (Some(value), Some(units)) => {
                    dom.set_attribute_utf16_units(handle, name, value, units)
                }
                (Some(value), None) => dom.set_attribute(handle, name, value),
                (None, _) => dom.remove_attribute(handle, name),
            },
        )
    }

    // The lookup determines which attribute changes. Its resolved identity
    // determines the same DOM effects for named and namespace-aware writes.
    fn mutate_attribute(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
        prior_value: Option<Arc<DomStringValue>>,
        new_value: Option<Arc<DomStringValue>>,
        apply: impl FnOnce(&mut NativeDom) -> bool,
    ) -> DomAttributeMutationOutcome {
        let value = new_value.as_deref().map(DomStringValue::as_str_lossy);
        let content_name = namespace.is_none().then_some(local_name);
        let mut tool_forms = Default::default();
        // These attributes can change who owns a control or which control a
        // label describes. Capture the old association before resetting it.
        if let Some(name @ ("form" | "for" | "id" | "type")) = content_name {
            self.tool_form_attribute_change(handle, name, &mut tool_forms);
        }
        let radio_form_owners = self.radio_form_owners_before_attribute_change(
            handle,
            namespace,
            local_name,
            prior_value.as_deref(),
            new_value.as_deref(),
        );
        let records_enabled = self.mutation_records_enabled();
        let slot_changes = self.slot_attribute_mutation_snapshots(
            handle,
            namespace,
            local_name,
            prior_value.as_deref().map(DomStringValue::as_str_lossy),
            value.unwrap_or_default(),
        );
        let input_value_change =
            self.input_type_value_attribute_change(handle, namespace, local_name, value);
        let focus_before = self.focus_before_attribute_change(handle, namespace, local_name);
        let select_change = self.select_before_attribute_change(
            handle,
            namespace,
            local_name,
            prior_value.is_some(),
            value.is_some(),
        );
        let mut effects = if apply(&mut self.dom) {
            if content_name == Some("http-equiv") {
                self.dom.note_meta_csp_candidate(handle);
            }
            self.invalidate_shadow_slot_name_index_for_attribute(handle, namespace, local_name);
            self.record_attribute_mutation_with_named_lookup(handle, namespace, local_name);
            let mut effects = self.node_update_effects(handle);
            if let Some(name) = content_name {
                self.tool_form_attribute_change(handle, name, &mut tool_forms);
                effects.tool_forms = tool_forms;
            }
            self.mark_stylesheet_owner_attribute_change(
                &mut effects,
                handle,
                namespace,
                local_name,
            );
            if let Some(trigger) = self.script_attribute_trigger(
                handle,
                namespace,
                local_name,
                prior_value.as_deref().map(DomStringValue::as_str_lossy),
                value,
            ) {
                effects.mark_script_prepare_trigger(handle, trigger);
            }
            effects.mark_attribute_change(
                handle,
                local_name,
                namespace,
                prior_value.clone(),
                new_value.clone(),
                records_enabled,
            );
            if let Some(change) = input_value_change {
                change.record(&mut effects, handle, records_enabled);
            }
            slot_changes.record(self, &mut effects, handle);
            self.finish_focus_mutation(focus_before, &mut effects);
            effects
        } else if let Some(value) = new_value.as_ref()
            && prior_value.as_ref() == Some(value)
        {
            self.same_value_attribute_effects(
                handle,
                local_name,
                namespace,
                prior_value.clone(),
                value.clone(),
                records_enabled,
            )
        } else {
            return DomAttributeMutationOutcome::new(
                DomMutationEffects::default(),
                prior_value,
                new_value,
            );
        };
        self.normalize_checked_radio_groups_after_form_owner_changes(
            &radio_form_owners,
            &mut effects,
        );
        self.finish_select_attribute_change(select_change, &mut effects);
        DomAttributeMutationOutcome::new(effects, prior_value, new_value)
    }

    fn script_attribute_trigger(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
        prior_value: Option<&str>,
        value: Option<&str>,
    ) -> Option<ScriptPrepareTriggerKind> {
        let value = value?;
        let is_source = match (namespace, local_name) {
            (None, "async") => {
                return self
                    .is_script_element(handle)
                    .then_some(ScriptPrepareTriggerKind::AsyncAttributeAdded);
            }
            // Every HTML src assignment invokes preparation, including
            // an empty value. The loader owns the already-started guard.
            (None, "src") => {
                return self
                    .is_html_element_named(handle, "script")
                    .then_some(ScriptPrepareTriggerKind::SourceAttributeAdded);
            }
            (None, "href") => self.element(handle)?.is_svg_element("script"),
            (Some("http://www.w3.org/1999/xlink"), "href") => {
                let element = self.element(handle)?;
                element.is_svg_element("script") && element.attribute_ns("", "href").is_none()
            }
            _ => return None,
        };
        (is_source && prior_value.is_none_or(str::is_empty) && !value.is_empty())
            .then_some(ScriptPrepareTriggerKind::SourceAttributeAdded)
    }

    fn record_attribute_mutation_with_named_lookup(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) {
        if namespace.is_none() && local_name == "open" {
            self.dom.update_open_dialog(handle, true);
        }
        let changes_named_lookup = namespace.is_none() && matches!(local_name, "id" | "name");
        if changes_named_lookup {
            // Live lookup validates the current value in the monotonic candidate index.
            self.record_named_index_candidate(handle);
        }
        self.record_attribute_mutation(handle, namespace, local_name);
        if changes_named_lookup {
            self.update_target_after_indicated_part_mutation(handle);
        }
    }

    fn radio_form_owners_before_attribute_change(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
        old_value: Option<&DomStringValue>,
        new_value: Option<&DomStringValue>,
    ) -> Vec<CheckedRadioFormOwner> {
        if namespace.is_some() {
            return Vec::new();
        }
        match local_name {
            "form" if old_value.is_some() || new_value.is_some() => {
                let before = self.checked_radio_form_owner(handle);
                self.reset_parser_form_owner_for_form_attribute_mutation(handle);
                before.into_iter().collect()
            }
            "id" if old_value != new_value && self.is_connected_to_document(handle) => {
                let Some(root) = self.root_node_handle(handle) else {
                    return Vec::new();
                };
                let old_id = old_value.map(DomStringValue::as_str_lossy);
                let new_id = new_value.map(DomStringValue::as_str_lossy);
                let ids = old_id
                    .into_iter()
                    .chain(new_id.filter(|id| Some(*id) != old_id))
                    .filter(|id| !id.is_empty());
                self.checked_radio_form_owners_referencing(root, ids)
            }
            _ => Vec::new(),
        }
    }

    fn select_before_attribute_change(
        &self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
        was_present: bool,
        is_present: bool,
    ) -> Option<SelectAttributeChange> {
        if namespace.is_some()
            || !matches!(local_name, "size" | "multiple" | "selected" | "disabled")
            || (local_name != "size" && was_present == is_present)
        {
            return None;
        }
        let element = self.node(handle)?.as_element()?;
        let select = match local_name {
            "size" | "multiple" if element.is_html_select() => handle,
            "selected" | "disabled" if element.is_html_option() => {
                self.option_nearest_ancestor_select(handle)?
            }
            "disabled" if element.is_html_element("optgroup") => {
                self.optgroup_nearest_ancestor_select(handle)?
            }
            _ => return None,
        };
        let was_multiple = self.node(select)?.as_element()?.has_attribute("multiple");
        let option_selectedness =
            (local_name == "selected" && !element.selected_dirty()).then_some((handle, is_present));
        let previous_selection = if was_multiple && local_name != "multiple" {
            option_selectedness?;
            None
        } else {
            self.select_selected_option_elements(select)
                .first()
                .copied()
        };
        Some(SelectAttributeChange {
            select,
            previous_selection,
            was_multiple,
            option_selectedness,
        })
    }

    fn finish_select_attribute_change(
        &mut self,
        change: Option<SelectAttributeChange>,
        effects: &mut DomMutationEffects,
    ) {
        let Some(change) = change else {
            return;
        };
        let select = change.select;
        let is_multiple = self
            .node(select)
            .and_then(Node::as_element)
            .is_some_and(|element| element.has_attribute("multiple"));
        // The effective selection can be an implicit fallback. Keep it through
        // size and disabledness changes unless the mutation deselected it.
        let preferred = match change.option_selectedness {
            Some((option, true)) => Some(option),
            Some((option, false)) => change.previous_selection.filter(|&old| old != option),
            None => change.previous_selection,
        };
        if let Some(preferred) = preferred {
            let _ = self.set_option_selectedness_preserving_dirty(preferred, true);
            if !is_multiple
                && (change.was_multiple || change.option_selectedness == Some((preferred, true)))
            {
                for option in self.select_option_elements(select) {
                    if option != preferred
                        && self.set_option_selectedness_preserving_dirty(option, false)
                    {
                        effects.mark_option_selectedness_change(option);
                    }
                }
            }
        }
        if is_multiple {
            if !change.was_multiple {
                effects.mark_selectedcontent_update(select);
            } else if let Some((option, _)) = change.option_selectedness {
                effects.mark_option_selectedness_change(option);
            }
            return;
        }

        let _ = self.set_select_explicit_none_state(select, false);
        let selected = self
            .select_selected_option_elements(select)
            .first()
            .copied();
        if let Some(selected) = selected {
            let _ = self.set_option_selectedness_preserving_dirty(selected, true);
        }
        if selected != change.previous_selection {
            // A previously implicit selection can change without a stored
            // selected flag to update on the old option.
            for option in change.previous_selection.into_iter().chain(selected) {
                effects.mark_option_selectedness_change(option);
            }
        }
        let removed_selection = change
            .previous_selection
            .is_some_and(|previous| change.option_selectedness == Some((previous, false)));
        if change.was_multiple || removed_selection || selected != change.previous_selection {
            effects.mark_selectedcontent_update(select);
        }
    }

    pub fn set_attribute_ns_effects(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        _qualified_name: &str,
        value: &str,
    ) -> DomMutationEffects {
        let outcome =
            self.set_attribute_ns_mutation_outcome(handle, namespace, prefix, local_name, value);
        self.finish_native_attribute_change(outcome)
    }

    pub fn set_attribute_ns_mutation_outcome(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        value: &str,
    ) -> DomAttributeMutationOutcome {
        self.mutate_attribute_ns(
            handle,
            namespace,
            prefix,
            local_name,
            Some(value),
            None,
            false,
        )
    }

    pub fn set_attribute_ns_utf16_units_mutation_outcome(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        value: &str,
        units: Vec<u16>,
    ) -> DomAttributeMutationOutcome {
        self.mutate_attribute_ns(
            handle,
            namespace,
            prefix,
            local_name,
            Some(value),
            Some(units),
            false,
        )
    }

    /// Attach an Attr's name and value at its namespace/local-name position.
    pub fn set_attribute_node_mutation_outcome(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        value: &str,
        units: Vec<u16>,
    ) -> DomAttributeMutationOutcome {
        self.mutate_attribute_ns(
            handle,
            namespace,
            prefix,
            local_name,
            Some(value),
            Some(units),
            true,
        )
    }

    fn mutate_attribute_ns(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        prefix: Option<&str>,
        local_name: &str,
        value: Option<&str>,
        units: Option<Vec<u16>>,
        replace_existing_prefix: bool,
    ) -> DomAttributeMutationOutcome {
        let namespace = namespace.filter(|namespace| !namespace.is_empty());
        let prior_value = self
            .dom
            .get_attribute_ns_dom_string_value(handle, namespace, local_name)
            .map(Arc::new);
        self.mutate_attribute(
            handle,
            namespace,
            local_name,
            prior_value,
            value.map(|value| Self::attribute_mutation_value(value, units.as_deref())),
            |dom| match value {
                Some(value) => dom.set_attribute_ns_with_utf16_units(
                    handle,
                    namespace,
                    prefix,
                    local_name,
                    value,
                    units,
                    replace_existing_prefix,
                ),
                None => dom.remove_attribute_ns(handle, namespace, local_name),
            },
        )
    }

    fn same_value_attribute_effects(
        &self,
        handle: DomHandle,
        local_name: &str,
        namespace: Option<&str>,
        prior_value: Option<Arc<DomStringValue>>,
        new_value: Arc<DomStringValue>,
        records_enabled: bool,
    ) -> DomMutationEffects {
        let mut effects = DomMutationEffects::default();
        if records_enabled {
            effects.queue_attribute_mutation_record(
                handle,
                local_name,
                namespace,
                prior_value.clone(),
                Some(new_value.clone()),
            );
        }
        // Observer records apply to every same-value write. Meta processing
        // is an independent semantic effect and must not queue a second record.
        if self.is_html_element_named(handle, "meta")
            && namespace.is_none()
            && matches!(local_name, "content" | "http-equiv")
        {
            effects.mark_attribute_change(
                handle,
                local_name,
                namespace,
                prior_value,
                Some(new_value),
                false,
            );
        }
        effects
    }

    pub fn remove_attribute_effects(
        &mut self,
        handle: DomHandle,
        name: &str,
    ) -> DomMutationEffects {
        let outcome = self.remove_attribute_mutation_outcome(handle, name);
        self.finish_native_attribute_change(outcome)
    }

    pub fn remove_attribute_mutation_outcome(
        &mut self,
        handle: DomHandle,
        name: &str,
    ) -> DomAttributeMutationOutcome {
        self.mutate_qualified_attribute(handle, name, None, None)
    }

    pub fn remove_attribute_ns_effects(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) -> DomMutationEffects {
        let outcome = self.remove_attribute_ns_mutation_outcome(handle, namespace, local_name);
        self.finish_native_attribute_change(outcome)
    }

    pub fn remove_attribute_ns_mutation_outcome(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) -> DomAttributeMutationOutcome {
        self.mutate_attribute_ns(handle, namespace, None, local_name, None, None, false)
    }

    pub fn remove_attribute(&mut self, handle: DomHandle, name: &str) -> bool {
        self.remove_attribute_effects(handle, name).did_change()
    }

    pub fn remove_attribute_ns(
        &mut self,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) -> bool {
        self.remove_attribute_ns_effects(handle, namespace, local_name)
            .did_change()
    }

    fn mark_stylesheet_owner_attribute_change(
        &self,
        effects: &mut DomMutationEffects,
        handle: DomHandle,
        namespace: Option<&str>,
        local_name: &str,
    ) {
        if self.is_html_element_named(handle, "link") || self.is_inline_style_sheet_owner(handle) {
            effects.mark_stylesheet_owner_attribute_change(
                handle,
                namespace,
                local_name,
                self.dom.stylesheet_candidate_tree_scope_for_node(handle),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xlink_href_prepares_svg_scripts_when_it_supplies_the_source() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let svg = Some("http://www.w3.org/2000/svg");
        let xlink = Some("http://www.w3.org/1999/xlink");
        let script = host.create_element_ns(svg, "script").unwrap();

        let effects = host.set_attribute_ns_effects(
            script,
            xlink,
            Some("link"),
            "href",
            "link:href",
            "first.js",
        );
        let [trigger] = effects.scripts().prepare_triggers() else {
            panic!("expected one script preparation trigger");
        };
        assert_eq!(trigger.handle(), script);
        assert_eq!(
            trigger.kind(),
            ScriptPrepareTriggerKind::SourceAttributeAdded
        );

        let script = host.create_element_ns(svg, "script").unwrap();
        let foreign = host.set_attribute_ns_effects(
            script,
            Some("urn:test"),
            Some("other"),
            "href",
            "other:href",
            "ignored.js",
        );
        assert!(foreign.scripts().prepare_triggers().is_empty());

        host.set_attribute(script, "href", "");
        let shadowed = host.set_attribute_ns_effects(
            script,
            xlink,
            Some("xlink"),
            "href",
            "xlink:href",
            "shadowed.js",
        );
        assert!(shadowed.scripts().prepare_triggers().is_empty());
    }
    use crate::native::NativeDom;

    #[test]
    fn content_and_qualified_name_lookups_keep_distinct_attribute_identities() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let input = host.create_element("input");
        let ns = Some("urn:other");
        host.set_attribute_ns(input, ns, None, "id", "foreign");
        host.set_attribute_ns(input, ns, Some("x"), "title", "prefixed");
        assert!(!host.has_attribute(input, "id"));
        assert_eq!(host.get_attribute(input, "id"), None);
        assert!(host.has_attribute_by_qualified_name(input, "ID"));
        assert_eq!(
            host.attribute_by_qualified_name(input, "X:Title"),
            Some("prefixed")
        );
        assert_eq!(host.get_attribute(input, "x:title"), None);

        host.set_attribute_ns(input, None, None, "id", "local");
        let element = host.element(input).unwrap();
        assert_eq!(element.id(), Some("local"));
        assert_eq!(element.attribute_by_qualified_name("id"), Some("foreign"));
        assert_eq!(host.get_attribute(input, "id").as_deref(), Some("local"));
        assert_eq!(
            host.attribute_by_qualified_name(input, "ID"),
            Some("foreign")
        );

        host.set_attribute(input, "ID", "updated");
        assert_eq!(
            host.get_attribute_ns(input, ns, "id").as_deref(),
            Some("updated")
        );
        assert_eq!(host.element(input).unwrap().id(), Some("local"));
        host.remove_attribute(input, "ID");
        assert_eq!(host.attribute_by_qualified_name(input, "ID"), Some("local"));
        assert!(host.has_attribute(input, "id"));
    }

    #[test]
    fn namespace_aware_script_writes_only_prepare_for_content_attributes() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let script = host.create_element("script");
        for (name, value, kind) in [
            (
                "src",
                "app.js",
                ScriptPrepareTriggerKind::SourceAttributeAdded,
            ),
            ("async", "", ScriptPrepareTriggerKind::AsyncAttributeAdded),
        ] {
            let foreign =
                host.set_attribute_ns_effects(script, Some("urn:other"), None, name, name, value);
            assert!(foreign.scripts().prepare_triggers().is_empty());
            let local = host.set_attribute_ns_effects(script, None, None, name, name, value);
            let triggers = local.scripts().prepare_triggers();
            assert_eq!(triggers.len(), 1);
            assert_eq!(triggers[0].kind(), kind);
            let same = host.set_attribute_ns_effects(script, None, None, name, name, value);
            assert!(same.scripts().prepare_triggers().is_empty());
        }
    }

    #[test]
    fn namespace_aware_selected_write_updates_single_select_state() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let select = host.create_element("select");
        let first = host.create_element("option");
        let second = host.create_element("option");
        host.append_child(select, first);
        host.append_child(select, second);
        host.set_attribute(first, "selected", "");
        host.set_attribute_ns(second, Some("urn:other"), None, "selected", "");
        assert_eq!(host.select_selected_option_elements(select), [first]);
        host.set_attribute_ns(second, None, None, "selected", "");
        assert_eq!(host.select_selected_option_elements(select), [second]);
        assert!(!host.element(first).unwrap().selected());
    }

    #[test]
    fn changed_attribute_effects_use_the_actual_attribute_identity() {
        for (html, setter, local_name, namespace, prefix) in [
            (true, "CONTENT", "content", None, None),
            (false, "CONTENT", "CONTENT", None, None),
            (true, "content", "content", Some("urn:test"), None),
            (true, "p:content", "content", Some("urn:test"), Some("p")),
        ] {
            let url = url::Url::parse("https://example.test/").unwrap();
            let dom = if html {
                NativeDom::new_html(url)
            } else {
                NativeDom::new_xml(url)
            };
            let mut host = DomHost::from_dom(dom);
            let meta = host
                .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "meta")
                .unwrap();
            host.set_attribute_ns(meta, namespace, prefix, local_name, "before");
            host.set_mutation_observer_records_enabled(true);
            let effects = host.set_attribute_effects(meta, setter, "after");
            let mutations = effects.style().attribute_mutations();
            assert_eq!(mutations.len(), 1);
            assert_eq!(mutations[0].local_name(), local_name, "{setter}");
            assert_eq!(mutations[0].namespace(), namespace, "{setter}");
            let records = effects.observer_records().records();
            assert_eq!(records.len(), 1);
            let DomMutationRecordKind::Attributes(record) = records[0].kind() else {
                panic!("attribute record")
            };
            assert_eq!(record.local_name(), local_name);
            assert_eq!(record.namespace(), namespace);
            assert_eq!(record.old_value(), Some("before"));
        }
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let meta = host.create_element("meta");
        let effects =
            host.set_attribute_ns_effects(meta, Some(""), None, "CONTENT", "CONTENT", "after");
        let mutation = &effects.style().attribute_mutations()[0];
        assert_eq!(mutation.local_name(), "CONTENT");
        assert_eq!(mutation.namespace(), None);
    }

    #[test]
    fn html_attribute_mutations_track_layout_only_for_native_inputs() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let document = host.document_handle();
        let container = host.create_element("div");
        assert!(host.append_child(document, container));
        let version = host.document_layout_version(document);
        let dom_version = host.dom_version();
        for attribute in ["x", "width", "align", "rows", "name", "content", "unknown"] {
            assert!(host.set_attribute(container, attribute, "2"));
            assert_eq!(
                host.document_layout_version(document),
                version,
                "{attribute}"
            );
        }
        assert!(host.dom_version() > dom_version);

        for (tag, attribute) in [
            ("canvas", "width"),
            ("textarea", "rows"),
            ("td", "colspan"),
            ("li", "value"),
            ("iframe", "scrolling"),
            ("a", "href"),
            ("meta", "name"),
            ("meta", "content"),
        ] {
            let element = host.create_element(tag);
            assert!(host.append_child(container, element));
            let version = host.document_layout_version(document);
            assert!(host.set_attribute(element, attribute, "2"));
            assert!(
                host.document_layout_version(document) > version,
                "{tag}.{attribute}"
            );
        }
    }

    #[test]
    fn native_layout_change_takes_precedence_over_scroll_for_the_same_target() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let document = host.document_handle();
        let container = host.create_element("div");
        let canvas = host.create_element("canvas");
        assert!(host.append_child(document, container));
        assert!(host.append_child(container, canvas));

        host.track_layout_changes(Some(document));
        host.note_tracked_scroll_target(container);
        host.note_tracked_scroll_target(canvas);
        assert_eq!(
            host.tracked_layout_targets(document),
            Some(vec![
                (container, LayoutTargetChange::Scroll),
                (canvas, LayoutTargetChange::Scroll),
            ])
        );

        assert!(host.set_attribute(canvas, "width", "42"));
        host.note_tracked_scroll_target(canvas);
        assert_eq!(
            host.tracked_layout_targets(document),
            Some(vec![
                (container, LayoutTargetChange::Scroll),
                (canvas, LayoutTargetChange::Node),
            ])
        );
    }

    #[test]
    fn removing_an_svg_reference_by_qualified_name_invalidates_layout() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.test/").unwrap(),
        ));
        let document = host.document_handle();
        let reference = host
            .create_element_ns(Some("http://www.w3.org/2000/svg"), "use")
            .unwrap();
        assert!(host.append_child(document, reference));
        let xlink = Some("http://www.w3.org/1999/xlink");
        host.set_attribute_ns(reference, xlink, Some("data-link"), "href", "#shape");
        host.set_mutation_observer_records_enabled(true);
        let version = host.document_layout_version(document);

        let removal = host.remove_attribute_mutation_outcome(reference, "data-link:href");

        assert_eq!(removal.old_value(), Some("#shape"));
        assert_eq!(host.get_attribute_ns(reference, xlink, "href"), None);
        assert_eq!(host.document_layout_version(document), version + 1);
        let [mutation] = removal.effects().style().attribute_mutations() else {
            panic!("expected one attribute mutation");
        };
        assert_eq!(mutation.local_name(), "href");
        assert_eq!(mutation.namespace(), xlink);
        let [record] = removal.effects().observer_records().records() else {
            panic!("expected one observer record");
        };
        let DomMutationRecordKind::Attributes(record) = record.kind() else {
            panic!("expected an attribute record");
        };
        assert_eq!(record, mutation);
    }

    #[test]
    fn same_value_meta_attribute_sets_keep_semantic_effects_without_observers() {
        for records_enabled in [false, true] {
            for namespace_aware in [false, true] {
                for name in ["content", "http-equiv"] {
                    let mut host = DomHost::from_dom(NativeDom::new_html(
                        url::Url::parse("https://example.test/").unwrap(),
                    ));
                    let meta = host.create_element("meta");
                    host.set_attribute(meta, name, "unchanged");
                    host.set_mutation_observer_records_enabled(records_enabled);
                    let effects = if namespace_aware {
                        host.set_attribute_ns_effects(meta, None, None, name, name, "unchanged")
                    } else {
                        host.set_attribute_effects(meta, name, "unchanged")
                    };
                    assert_eq!(
                        effects.style().attribute_mutations().len(),
                        1,
                        "{name}, namespace-aware={namespace_aware}, observers={records_enabled}"
                    );
                    let mutation = &effects.style().attribute_mutations()[0];
                    assert_eq!(mutation.target(), meta);
                    assert_eq!(mutation.local_name(), name);
                    assert_eq!(mutation.namespace(), None);
                    assert_eq!(mutation.old_value(), Some("unchanged"));
                    assert_eq!(mutation.new_value(), Some("unchanged"));
                    assert_eq!(
                        effects.observer_records().records().len(),
                        usize::from(records_enabled)
                    );
                }
            }
        }
    }

    #[test]
    fn same_value_unrelated_attribute_sets_do_not_notify_meta_processing() {
        for (tag, namespace, name) in [
            ("div", None, "content"),
            ("meta", None, "id"),
            ("meta", Some("urn:test"), "content"),
            ("meta", None, "CONTENT"),
        ] {
            let mut host = DomHost::from_dom(NativeDom::new_html(
                url::Url::parse("https://example.test/").unwrap(),
            ));
            let element = host.create_element(tag);
            host.set_attribute_ns_effects(element, namespace, None, name, name, "unchanged");
            let effects =
                host.set_attribute_ns_effects(element, namespace, None, name, name, "unchanged");
            assert!(
                effects.style().attribute_mutations().is_empty(),
                "{tag}, {namespace:?}, {name}"
            );
            assert!(!effects.did_change());
        }
    }

    #[test]
    fn same_value_plain_attribute_sets_keep_existing_attribute_identity() {
        for records_enabled in [true, false] {
            for (html_document, setter, local_name, namespace, prefix, semantic) in [
                (false, "CONTENT", "CONTENT", None, None, false),
                (false, "HTTP-EQUIV", "HTTP-EQUIV", None, None, false),
                (false, "content", "content", None, None, true),
                (true, "CONTENT", "content", None, None, true),
                (true, "HTTP-EQUIV", "http-equiv", None, None, true),
                (true, "content", "content", Some("urn:test"), None, false),
                (
                    true,
                    "http-equiv",
                    "http-equiv",
                    Some("urn:test"),
                    None,
                    false,
                ),
                (
                    true,
                    "p:content",
                    "content",
                    Some("urn:test"),
                    Some("p"),
                    false,
                ),
            ] {
                let url = url::Url::parse("https://example.test/").unwrap();
                let dom = if html_document {
                    NativeDom::new_html(url)
                } else {
                    NativeDom::new_xml(url)
                };
                let mut host = DomHost::from_dom(dom);
                let meta = host
                    .create_element_ns(Some("http://www.w3.org/1999/xhtml"), "meta")
                    .unwrap();
                host.set_attribute_ns(meta, namespace, prefix, local_name, "unchanged");
                if namespace.is_some() && prefix.is_none() {
                    host.set_attribute_ns(meta, None, None, local_name, "unchanged");
                }
                host.set_mutation_observer_records_enabled(records_enabled);
                let effects = host.set_attribute_effects(meta, setter, "unchanged");
                let records = effects.observer_records().records();
                assert_eq!(records.len(), usize::from(records_enabled));
                if records_enabled {
                    let DomMutationRecordKind::Attributes(mutation) = records[0].kind() else {
                        panic!("expected an attribute record");
                    };
                    assert_eq!(mutation.local_name(), local_name, "{setter}");
                    assert_eq!(mutation.namespace(), namespace, "{setter}");
                    assert_eq!(mutation.old_value(), Some("unchanged"));
                }
                assert_eq!(
                    effects.style().attribute_mutations().len(),
                    usize::from(semantic),
                    "{setter}, namespace={namespace:?}, HTML={html_document}, observers={records_enabled}",
                );
            }
        }
    }

    #[test]
    fn attribute_mutation_snapshots_retain_utf16_after_later_writes() {
        for observe in [false, true] {
            for namespace in [None, Some("urn:values")] {
                let mut host = DomHost::from_dom(NativeDom::new_html(
                    url::Url::parse("https://attribute-values.test/").unwrap(),
                ));
                let element = host.create_element("div");
                host.set_mutation_observer_records_enabled(observe);
                let old_units = [0xd800, 0x41];
                let new_units = [0xd801, 0x41];
                for units in [&old_units, &new_units] {
                    let outcome = if let Some(namespace) = namespace {
                        host.set_attribute_ns_utf16_units_mutation_outcome(
                            element,
                            Some(namespace),
                            Some("v"),
                            "data-value",
                            &String::from_utf16_lossy(units),
                            units.to_vec(),
                        )
                    } else {
                        host.set_attribute_utf16_units_mutation_outcome(
                            element,
                            "data-value",
                            &String::from_utf16_lossy(units),
                            units.to_vec(),
                        )
                    };
                    if units == &old_units {
                        assert_eq!(outcome.old_value(), None);
                        continue;
                    }
                    let (effects, old_value, new_value) = outcome.into_parts();
                    let old_value = old_value.unwrap();
                    let new_value = new_value.unwrap();
                    assert_eq!(&*old_value.utf16_units(), &old_units);
                    assert_eq!(&*new_value.utf16_units(), &new_units);
                    let style = &effects.style().attribute_mutations()[0];
                    assert!(Arc::ptr_eq(&old_value, &style.shared_old_value().unwrap()));
                    assert!(Arc::ptr_eq(&new_value, &style.shared_new_value().unwrap()));
                    assert_eq!(
                        effects.observer_records().records().len(),
                        usize::from(observe)
                    );
                    if observe {
                        let DomMutationRecordKind::Attributes(record) =
                            effects.observer_records().records()[0].kind()
                        else {
                            panic!("expected attribute record");
                        };
                        assert!(Arc::ptr_eq(&old_value, &record.shared_old_value().unwrap()));
                        assert!(Arc::ptr_eq(&new_value, &record.shared_new_value().unwrap()));
                    }
                    let removal = if let Some(namespace) = namespace {
                        host.remove_attribute_ns_mutation_outcome(
                            element,
                            Some(namespace),
                            "data-value",
                        )
                    } else {
                        host.remove_attribute_mutation_outcome(element, "data-value")
                    };
                    let (_, removed_value, absent_value) = removal.into_parts();
                    assert_eq!(&*removed_value.unwrap().utf16_units(), &new_units);
                    assert!(absent_value.is_none());
                    host.set_attribute(element, "data-value", "later");
                    assert_eq!(&*old_value.utf16_units(), &old_units);
                    assert_eq!(&*new_value.utf16_units(), &new_units);
                }
            }
        }
    }

    #[test]
    fn unchanged_attribute_records_keep_the_original_utf16_snapshot() {
        for observe in [false, true] {
            let mut host = DomHost::from_dom(NativeDom::new_html(
                url::Url::parse("https://attribute-values.test/").unwrap(),
            ));
            let element = host.create_element("div");
            let units = vec![0xdc00];
            host.set_attribute_utf16_units(element, "data-value", "�", units.clone());
            host.set_mutation_observer_records_enabled(observe);
            let (effects, old_value, new_value) = host
                .set_attribute_utf16_units_mutation_outcome(
                    element,
                    "data-value",
                    "�",
                    units.clone(),
                )
                .into_parts();
            assert!(effects.style().attribute_mutations().is_empty());
            assert_eq!(
                effects.observer_records().records().len(),
                usize::from(observe)
            );
            assert_eq!(&*old_value.unwrap().utf16_units(), &units);
            assert_eq!(&*new_value.unwrap().utf16_units(), &units);
        }
    }
}
