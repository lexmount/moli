use super::insert_text::{
    EditingInsertionTarget, editing_host_at_boundary, editing_insertion_target,
};
use crate::document_runtime::DomHandle;
use crate::dom::native::{
    DomAttributeMutation, DomChildListMutation, DomHost, DomMutationEffects, DomMutationRecordKind,
    DomStringValue, Node,
};
use crate::native_bridge::{
    DocumentSelectionSnapshot, PageScriptHost,
    element::{
        TextEditInputType, construct_input_event, dispatch_public_event,
        is_text_control_user_editable, text_control_set_selection_range_with_direction_internal,
    },
    node_owner_document_relevant_context,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
};

pub(in crate::native_bridge) const HISTORY_LIMIT: usize = 100;

#[derive(Clone, Copy)]
pub(in crate::native_bridge) enum Direction {
    Undo,
    Redo,
}

impl Direction {
    fn input_type(self) -> TextEditInputType {
        match self {
            Self::Undo => TextEditInputType::HistoryUndo,
            Self::Redo => TextEditInputType::HistoryRedo,
        }
    }
}

#[derive(Default)]
struct History {
    undo: VecDeque<Edit>,
    redo: VecDeque<Edit>,
}

impl History {
    fn entries(&mut self, direction: Direction) -> &mut VecDeque<Edit> {
        match direction {
            Direction::Undo => &mut self.undo,
            Direction::Redo => &mut self.redo,
        }
    }
}

type HistoryStore = RefCell<HashMap<DomHandle, History>>;
type Recording = RefCell<Edit>;

struct Edit {
    document: DomHandle,
    host: DomHandle,
    selection: Option<DocumentSelectionSnapshot>,
    backward: bool,
    changes: Vec<Change>,
}

enum Change {
    ChildList(DomChildListMutation),
    Attribute(DomAttributeMutation),
    CharacterData {
        node: DomHandle,
        before: DomStringValue,
        after: DomStringValue,
    },
}

pub(super) fn record<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    document: DomHandle,
    action: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    let Some(EditingInsertionTarget::EditingHost(host)) =
        editing_insertion_target(unsafe { &*runtime }, document)
    else {
        return action(scope);
    };
    record_in_host(scope, runtime, document, host, action)
}

pub(crate) fn record_in_host<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    action: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    let Some(realm) = node_owner_document_relevant_context(scope, runtime, host) else {
        return action(scope);
    };
    let (result, edit) = capture(scope, runtime, document, host, action);
    if let Some(edit) = edit {
        let store = realm.get_slot::<HistoryStore>().unwrap_or_else(|| {
            let store = std::rc::Rc::new(HistoryStore::default());
            realm.set_slot(store.clone());
            store
        });
        let mut store = store.borrow_mut();
        let history = store.entry(document).or_default();
        history.redo.clear();
        if history.undo.len() == HISTORY_LIMIT {
            history.undo.pop_front();
        }
        history.undo.push_back(edit);
    }
    result
}

fn capture<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    document: DomHandle,
    host: DomHandle,
    action: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> (R, Option<Edit>) {
    let host_runtime = unsafe { &*runtime };
    let edit = Edit {
        document,
        host,
        selection: host_runtime.document_selection_range(document),
        backward: host_runtime.document_selection_is_backward(document),
        changes: Vec::new(),
    };
    let parent = scope.remove_slot::<Recording>();
    scope.set_slot(Recording::new(edit));
    // History needs mutation records even when the page has no observers.
    let records_were_enabled = host_runtime
        .dom_host()
        .replace_editing_mutation_records_enabled(true);
    let result = action(scope);
    unsafe { &*runtime }
        .dom_host()
        .replace_editing_mutation_records_enabled(records_were_enabled);
    let edit = scope
        .remove_slot::<Recording>()
        .expect("native editing capture")
        .into_inner();
    if let Some(parent) = parent {
        scope.set_slot(parent);
    }
    (result, (!edit.changes.is_empty()).then_some(edit))
}

/// Script invoked during an edit can mutate the DOM independently.
pub(crate) fn without_recording<'s, R>(
    scope: &mut v8::PinScope<'s, '_>,
    action: impl FnOnce(&mut v8::PinScope<'s, '_>) -> R,
) -> R {
    let recording = scope.remove_slot::<Recording>();
    let result = action(scope);
    if let Some(recording) = recording {
        scope.set_slot(recording);
    }
    result
}

pub(crate) fn record_mutations(
    scope: &mut v8::PinScope<'_, '_>,
    dom: &DomHost,
    effects: &DomMutationEffects,
) {
    let Some(recording) = scope.get_slot::<Recording>() else {
        return;
    };
    let mut edit = recording.borrow_mut();
    for record in effects.observer_records().records() {
        let node = record.target();
        if dom.owner_document_handle(node) != Some(edit.document) {
            continue;
        }
        let change = match record.kind() {
            DomMutationRecordKind::ChildList(change) => Change::ChildList(change.clone()),
            DomMutationRecordKind::Attributes(change)
                if change.namespace().is_none()
                    && change.shared_old_value() != change.shared_new_value() =>
            {
                Change::Attribute(change.clone())
            }
            DomMutationRecordKind::CharacterData {
                old_value: Some(before),
            } => {
                let Some(after) = dom.node(node).and_then(Node::character_data_value) else {
                    continue;
                };
                if after == before {
                    continue;
                }
                Change::CharacterData {
                    node,
                    before: before.clone(),
                    after: after.clone(),
                }
            }
            _ => continue,
        };
        edit.changes.push(change);
    }
}

// A focused editor has its own stack even when the document also has
// contenteditable transactions. Never borrow another editor's history.
fn focused_control(runtime: &PageScriptHost, document: DomHandle) -> Option<DomHandle> {
    let control = runtime.active_element_handle()?;
    (runtime.dom_host().owner_document_handle(control) == Some(document)
        && runtime.text_control_has_selection_editor(control))
    .then_some(control)
}

pub(super) fn can_apply<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    document: DomHandle,
    direction: Direction,
) -> bool {
    history_target(scope, runtime, document, direction).is_some()
}

fn history_target(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: *mut PageScriptHost,
    document: DomHandle,
    direction: Direction,
) -> Option<DomHandle> {
    let host = unsafe { &*runtime };
    if let Some(control) = focused_control(host, document) {
        return (host.document_is_fully_active(document)
            && is_text_control_user_editable(host, control)
            && host.can_apply_text_control_history(control, direction))
        .then_some(control);
    }
    let (_, store) = history(scope, runtime, document)?;
    let runtime = unsafe { &*runtime };
    store
        .borrow_mut()
        .get_mut(&document)?
        .entries(direction)
        .iter()
        .rev()
        .find(|edit| host_is_active(runtime, edit))
        .map(|edit| edit.host)
}

#[cfg(feature = "devtools")]
pub(crate) fn perform_history_shortcut(
    scope: &mut v8::PinScope<'_, '_>,
    runtime: *mut PageScriptHost,
    key: &str,
    modifiers: u8,
) -> Option<bool> {
    let focused = unsafe { &*runtime }.focused_document_and_element();
    let (document, _) = focused;
    // The viewport forwards both platform accelerators for form controls.
    let accelerator = if cfg!(feature = "molio")
        && matches!(modifiers & !8, 2 | 4)
        && key == "z"
        && focused_control(unsafe { &*runtime }, document).is_some()
    {
        modifiers & !8
    } else if cfg!(target_os = "macos") {
        4
    } else {
        2
    };
    let direction = match key {
        "z" if modifiers == accelerator => Direction::Undo,
        "z" if modifiers == (accelerator | 8) => Direction::Redo,
        "y" if !cfg!(target_os = "macos") && modifiers == accelerator => Direction::Redo,
        _ => return None,
    };
    let Some(target) = history_target(scope, runtime, document, direction) else {
        return Some(false);
    };
    let context = node_owner_document_relevant_context(scope, runtime, target)?;
    let scope = &mut v8::ContextScope::new(scope, context);
    if !crate::native_bridge::element::dispatch_beforeinput(
        scope,
        runtime,
        target,
        direction.input_type(),
        None,
    ) || unsafe { &*runtime }.focused_document_and_element() != focused
        || history_target(scope, runtime, document, direction) != Some(target)
    {
        return Some(false);
    }
    Some(apply(scope, runtime, document, direction, Some(target)))
}

pub(super) fn apply<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    document: DomHandle,
    direction: Direction,
    keyboard_target: Option<DomHandle>,
) -> bool {
    let host = unsafe { &*runtime };
    if let Some(control) = focused_control(host, document) {
        if !host.document_is_fully_active(document) || !is_text_control_user_editable(host, control)
        {
            return false;
        }
        let Some(realm) = node_owner_document_relevant_context(scope, runtime, control) else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, realm);
        let Some(selection) =
            unsafe { &mut *runtime }.apply_text_control_history(control, direction)
        else {
            return false;
        };
        text_control_set_selection_range_with_direction_internal(
            scope,
            runtime,
            control,
            selection.start,
            selection.end,
            selection.direction,
        );
        if let Some(event) = construct_input_event(scope, "input", direction.input_type(), None) {
            let _ = dispatch_public_event(scope, runtime, control, event);
        }
        return true;
    }
    let Some((realm, store)) = history(scope, runtime, document) else {
        return false;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    loop {
        let Some(edit) = store
            .borrow_mut()
            .get_mut(&document)
            .and_then(|history| history.entries(direction).pop_back())
        else {
            return false;
        };
        if !host_is_active(unsafe { &*runtime }, &edit) {
            continue;
        }
        // A stale edit can yield no inverse. Do not consume a different
        // editor's history under the first editor's beforeinput event.
        if keyboard_target.is_some_and(|target| target != edit.host) {
            store
                .borrow_mut()
                .entry(document)
                .or_default()
                .entries(direction)
                .push_back(edit);
            return false;
        }
        let roots: HashSet<_> = edit
            .changes
            .iter()
            .filter_map(|change| match change {
                Change::ChildList(change) => {
                    Some(change.added_nodes().iter().chain(change.removed_nodes()))
                }
                _ => None,
            })
            .flatten()
            .copied()
            .collect();
        let (_, inverse) = capture(scope, runtime, document, edit.host, |scope| {
            for change in edit.changes.iter().rev() {
                undo_change(scope, runtime, &edit, &roots, change);
            }
        });
        let Some(inverse) = inverse else {
            continue;
        };
        let opposite = match direction {
            Direction::Undo => Direction::Redo,
            Direction::Redo => Direction::Undo,
        };
        store
            .borrow_mut()
            .entry(document)
            .or_default()
            .entries(opposite)
            .push_back(inverse);
        if let Some(selection) = edit.selection {
            // In designMode a whole-document selection can have endpoints
            // on html even though only its body was edited.
            let host = unsafe { &*runtime };
            let dom = host.dom_host();
            let selection_root = if host.document_design_mode_enabled(document)
                && dom.document_body_handle_for_document(document) == Some(edit.host)
                && let Some(root) = dom.parent_node(edit.host)
                && (selection.start.container == root || selection.end.container == root)
            {
                root
            } else {
                edit.host
            };
            crate::context_bootstrap::restore_editing_selection(
                scope,
                runtime,
                document,
                selection_root,
                selection,
                edit.backward,
            );
        }
        if host_is_active(unsafe { &*runtime }, &edit)
            && let Some(event) = construct_input_event(scope, "input", direction.input_type(), None)
        {
            let _ = dispatch_public_event(scope, runtime, edit.host, event);
        }
        return true;
    }
}

fn history<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime: *mut PageScriptHost,
    document: DomHandle,
) -> Option<(v8::Local<'s, v8::Context>, std::rc::Rc<HistoryStore>)> {
    if !unsafe { &*runtime }.document_is_fully_active(document) {
        return None;
    }
    let realm = node_owner_document_relevant_context(scope, runtime, document)?;
    Some((realm, realm.get_slot::<HistoryStore>()?))
}

fn host_is_active(runtime: &PageScriptHost, edit: &Edit) -> bool {
    runtime.document_is_fully_active(edit.document)
        && editing_host_at_boundary(runtime, edit.document, edit.host) == Some(edit.host)
}

fn includes_node(dom: &DomHost, edit: &Edit, roots: &HashSet<DomHandle>, node: DomHandle) -> bool {
    if dom.owner_document_handle(node) != Some(edit.document) {
        return false;
    }
    let mut ancestor = node;
    loop {
        if ancestor == edit.host {
            return true;
        }
        let Some(parent) = dom.parent_node(ancestor) else {
            // A series of native mutations can populate a node before it is
            // inserted, or remove it before the inverse reattaches it.
            return roots.contains(&ancestor);
        };
        ancestor = parent;
    }
}

fn undo_change<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    edit: &Edit,
    roots: &HashSet<DomHandle>,
    change: &Change,
) {
    let runtime = unsafe { &mut *runtime_ptr };
    if !host_is_active(runtime, edit) {
        return;
    }
    let dom = runtime.dom_host();
    match change {
        Change::ChildList(change) if includes_node(dom, edit, roots, change.target()) => {
            let parent = change.target();
            for &node in change.added_nodes().iter().rev() {
                let dom = runtime.dom_host();
                if let Some(current_parent) = dom.parent_node(node)
                    && includes_node(dom, edit, roots, current_parent)
                {
                    runtime.remove_child(scope, runtime_ptr, current_parent, node);
                }
            }
            for &node in change.removed_nodes() {
                let dom = runtime.dom_host();
                if !includes_node(dom, edit, roots, parent)
                    || dom.owner_document_handle(node) != Some(edit.document)
                    || dom.parent_node(node).is_some()
                {
                    continue;
                }
                let reference = change
                    .next_sibling()
                    .filter(|&node| dom.parent_node(node) == Some(parent));
                runtime.insert_before(scope, runtime_ptr, parent, node, reference);
            }
        }
        Change::Attribute(change) if includes_node(dom, edit, roots, change.target()) => {
            let node = change.target();
            let name = change.local_name();
            let value = dom.get_attribute_ns_utf16_units(node, None, name);
            let expected = change
                .shared_new_value()
                .map(|value| value.utf16_units().to_vec());
            if value != expected {
                return;
            }
            if let Some(value) = change.shared_old_value() {
                crate::custom_elements::with_custom_element_reaction_scope(
                    scope,
                    runtime_ptr,
                    |scope| {
                        runtime.set_attribute_utf16_units_appending_to_current_reaction_queue(
                            scope,
                            runtime_ptr,
                            node,
                            name,
                            value.as_str_lossy(),
                            value.utf16_units().to_vec(),
                        )
                    },
                );
            } else {
                runtime.remove_attribute(scope, runtime_ptr, node, name);
            }
        }
        Change::CharacterData {
            node,
            before,
            after,
        } if includes_node(dom, edit, roots, *node)
            && dom.node(*node).and_then(Node::character_data_value) == Some(after) =>
        {
            let current = after.utf16_units();
            let restored = before.utf16_units();
            let prefix = current
                .iter()
                .zip(restored.iter())
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = current[prefix..]
                .iter()
                .rev()
                .zip(restored[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            if runtime.set_character_data_value(scope, runtime_ptr, *node, before.clone(), false) {
                crate::context_bootstrap::live_ranges_character_data_edit(
                    scope,
                    *node,
                    prefix as u32,
                    (current.len() - prefix - suffix) as u32,
                    (restored.len() - prefix - suffix) as u32,
                );
            }
        }
        _ => {}
    }
}
