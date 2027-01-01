//! Live AbstractRange endpoints in a text control's UTF-16 value space.
//! They are independent of both DOM child offsets and the current selection.
use super::PageScriptHost;
use crate::document_runtime::DomHandle;
use crate::dom::forms::InputType;
use crate::dom::native::{DomHost, DomMutationEffects};
use crate::native_bridge::element::text_control_value;
use crate::native_bridge::identity::PositionOwner;
use crate::range_boundary::offset_after_text_edit;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

struct ControlRanges {
    input_type: Option<InputType>,
    value: String,
    ranges: HashMap<u32, ValueRange>,
}

struct ValueRange {
    offsets: Range<u32>,
    owner: PositionOwner,
}

impl ControlRanges {
    fn disconnect_all(&self) {
        for range in self.ranges.values() {
            range.owner.update([]);
        }
    }
}

#[derive(Default)]
pub(super) struct ValueRanges {
    next_id: u32,
    controls: Rc<RefCell<HashMap<DomHandle, ControlRanges>>>,
}

fn disconnect(controls: &mut HashMap<DomHandle, ControlRanges>, control: DomHandle, id: u32) {
    if let Some(state) = controls.get_mut(&control) {
        state.ranges.remove(&id);
        if state.ranges.is_empty() {
            controls.remove(&control);
        }
    }
}

impl ValueRanges {
    pub(super) fn extend_detached_node_roots(&self, roots: &mut HashSet<DomHandle>) {
        // In an Oilpan host the OpaqueRange itself owns the control edge.
        for (&control, state) in self.controls.borrow().iter() {
            if state.ranges.values().any(|range| !range.owner.traced()) {
                roots.insert(control);
            }
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.controls.borrow().is_empty()
    }

    pub(super) fn disconnect_subtree(&self, dom: &DomHost, root: DomHandle) {
        let mut controls = self.controls.borrow_mut();
        for node in dom.shadow_including_subtree(root) {
            if let Some(state) = controls.remove(&node) {
                state.disconnect_all();
            }
            if controls.is_empty() {
                break;
            }
        }
    }
}

impl PageScriptHost {
    pub(crate) fn reconcile_value_range_mutations(
        &self,
        dom: &DomHost,
        effects: &DomMutationEffects,
        state_preserving_move: bool,
    ) {
        if self.value_ranges.is_empty() {
            return;
        }
        for mutation in effects.style().attribute_mutations() {
            if mutation.namespace().is_none() && matches!(mutation.local_name(), "type" | "value") {
                self.reconcile_value_ranges(mutation.target(), None);
            }
        }
        for mutation in effects.style().child_list_mutations() {
            if !state_preserving_move {
                for &removed_child in mutation.removed_nodes() {
                    self.value_ranges.disconnect_subtree(dom, removed_child);
                }
            }
            self.reconcile_value_ranges(mutation.target(), None);
        }
        for &node in effects.style().character_data_mutations() {
            if let Some(parent) = dom.dom().parent_node(node) {
                self.reconcile_value_ranges(parent, None);
            }
        }
    }

    pub(crate) fn register_value_range(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        wrapper: v8::Local<'_, v8::Object>,
        control: DomHandle,
        offsets: Range<u32>,
    ) -> Option<(u32, impl FnOnce() + 'static)> {
        let element = self.dom_host().node(control)?.as_element()?;
        let input_type = element.is_html_input().then(|| element.input_type());
        let id = self.value_ranges.next_id.checked_add(1)?;
        self.value_ranges.next_id = id;
        let weak = v8::Weak::new(scope, wrapper);
        let owner = self.bridge.identity.bind_positions(scope, wrapper, weak);
        owner.update([control]);
        self.value_ranges
            .controls
            .borrow_mut()
            .entry(control)
            .or_insert_with(|| ControlRanges {
                input_type,
                value: text_control_value(self, control),
                ranges: HashMap::new(),
            })
            .ranges
            .insert(id, ValueRange { offsets, owner });
        // The page owns offsets only. A range must not keep the page alive,
        // and collecting one wrapper must not affect its siblings.
        let controls = Rc::downgrade(&self.value_ranges.controls);
        Some((id, move || {
            if let Some(controls) = controls.upgrade() {
                disconnect(&mut controls.borrow_mut(), control, id);
            }
        }))
    }

    pub(crate) fn value_range_offsets(&self, control: DomHandle, id: u32) -> Option<Range<u32>> {
        self.value_ranges
            .controls
            .borrow()
            .get(&control)?
            .ranges
            .get(&id)
            .map(|range| range.offsets.clone())
    }

    pub(crate) fn disconnect_value_range(&self, control: DomHandle, id: u32) {
        let mut controls = self.value_ranges.controls.borrow_mut();
        if let Some(range) = controls
            .get(&control)
            .and_then(|state| state.ranges.get(&id))
        {
            range.owner.update([]);
        }
        disconnect(&mut controls, control, id);
    }

    pub(super) fn reconcile_value_ranges(&self, control: DomHandle, replaced: Option<Range<u32>>) {
        let mut controls = self.value_ranges.controls.borrow_mut();
        let Some(state) = controls.get_mut(&control) else {
            return;
        };
        let dom = self.dom_host();
        if dom
            .node(control)
            .and_then(|node| node.as_element())
            .is_none_or(|element| {
                element.is_html_input().then(|| element.input_type()) != state.input_type
            })
        {
            state.disconnect_all();
            controls.remove(&control);
            return;
        }
        let value = text_control_value(self, control);
        if value == state.value {
            return;
        }
        let old_len = state.value.encode_utf16().count() as u32;
        let new_len = value.encode_utf16().count() as u32;
        state.value = value;
        // Full value assignment replaces the entire previous value, even
        // when there is a common prefix. Local edits supply their exact span.
        let edit = replaced.unwrap_or(0..old_len);
        let removed = edit.end - edit.start;
        let inserted = new_len.saturating_sub(old_len.saturating_sub(removed));
        for ValueRange { offsets, .. } in state.ranges.values_mut() {
            for at in [&mut offsets.start, &mut offsets.end] {
                *at = offset_after_text_edit(*at, edit.start, removed, inserted).min(new_len);
            }
        }
    }
}
