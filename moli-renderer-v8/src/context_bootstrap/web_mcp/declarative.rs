//! Native form registration following Chromium HTMLFormElement and FormMCPSchema.

use super::bindings::{check_target, document_owner, model_context_for_document};
use super::state::{FormInvocationState, RegisteredTool, ToolExecutor, ToolMetadata};
use super::tasks::queue_task;
use super::{events, execution, registry};
use crate::document_runtime::DomHandle;
use crate::native_bridge::{
    PageScriptHost,
    element::{form_associated_form_owner, label_control_handle},
};
use crate::util::context_host_ptr_from_global_bridge;

use crate::dom::native::{DomToolFormChange, Node};
use std::collections::{HashMap, HashSet};

pub(super) mod invocation;
mod schema;

pub(crate) fn note_form_owner(host: &mut PageScriptHost, form: DomHandle) {
    let dom = host.dom_host();
    if dom.is_connected_declarative_tool_form(form)
        && let Some(document) = dom.owner_document_handle(form)
    {
        host.native_bridge_mut()
            .web_mcp
            .dirty_forms
            .entry(document)
            .or_default()
            .insert(form);
    }
}

pub(crate) fn note_form_changes(
    scope: &mut v8::PinScope<'_, '_>,
    host: &mut PageScriptHost,
    changes: &[DomToolFormChange],
) {
    let mut removals = HashMap::<_, HashSet<_>>::new();
    for &change in changes {
        match change {
            DomToolFormChange::Form {
                document,
                form,
                removed,
            } => {
                host.native_bridge_mut()
                    .web_mcp
                    .dirty_forms
                    .entry(document)
                    .or_default()
                    .insert(form);
                if removed {
                    removals.entry(document).or_default().insert(form);
                }
            }
            DomToolFormChange::Label(label) => {
                host.native_bridge_mut().web_mcp.dirty_labels.insert(label);
            }
            DomToolFormChange::CustomElement(control) => {
                if let Some(form) = form_associated_form_owner(host, control) {
                    note_form_owner(host, form);
                }
            }
        }
    }

    // A form can have been renamed or reinserted before notification. Retire
    // the registration by its original document and handle, not its live name.
    let mut invalidated = HashSet::new();
    for (document, removed) in removals {
        let Some(entry) = host.native_bridge().web_mcp.documents.get(&document) else {
            continue;
        };
        let registrations = entry
            .tools
            .iter()
            .filter_map(|(name, tool)| {
                let ToolExecutor::Form { handle, .. } = tool.executor else {
                    return None;
                };
                removed.contains(&handle).then(|| (name.clone(), handle))
            })
            .collect::<Vec<_>>();
        let origin = entry.origin.clone();
        for (name, handle) in registrations {
            let _ = registry::take_tool(host, document, name);
            events::queue_form_removal_change(scope, host, document, &origin);
            invalidated.insert(handle);
        }
    }
    if invalidated.is_empty() {
        return;
    }
    for pending in host.native_bridge_mut().web_mcp.pending.values_mut() {
        let Some(form) = &mut pending.form else {
            continue;
        };
        // A protected removal already retired that registration. Later unrelated
        // mutations must not invalidate its captured response a second time.
        if invalidated.contains(&form.handle)
            && !matches!(
                form.state,
                FormInvocationState::Submitting | FormInvocationState::Responding
            )
        {
            form.state = FormInvocationState::Invalidated;
        }
    }
}

// Keep discovery outside V8: pages without declarative tools must not acquire
// another realm entry while completing unrelated parser or resource work.
pub(crate) fn prepare_registration_task(host: &mut PageScriptHost) -> bool {
    let document = host.document_handle();
    let owner = document_owner(host, document);
    if host.native_bridge().web_mcp.initialized_form_owner != owner {
        let initial_forms = host.dom_host().declarative_tool_forms(document);
        let store = &mut host.native_bridge_mut().web_mcp;
        // The scheduler discards tasks owned by the previous document. Its
        // queued marker must not prevent the replacement document's scan.
        store.form_registration_task_queued = false;
        store.initialized_form_owner = owner;
        if !initial_forms.is_empty() {
            store
                .dirty_forms
                .entry(document)
                .or_default()
                .extend(initial_forms);
        }
    }
    let store = &host.native_bridge().web_mcp;
    !store.form_registration_task_queued
        && (!store.dirty_forms.is_empty() || !store.dirty_labels.is_empty())
}

/// Queue the task after `prepare_registration_task` returned true.
pub(crate) fn queue_registration_task(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
) {
    unsafe { &mut *host_ptr }
        .native_bridge_mut()
        .web_mcp
        .form_registration_task_queued = true;
    let callback =
        v8::Function::new(scope, registration_callback).expect("WebMCP form registration task");
    queue_task(scope, host_ptr, callback);
}

// A label can move between forms, or stop labelling any control. The published
// schema knows its old dependencies. Resolve the new ones against the final DOM.
fn collect_label_owners(host: &mut PageScriptHost) {
    let store = &mut host.native_bridge_mut().web_mcp;
    if store.dirty_labels.is_empty() {
        return;
    }
    let dirty = std::mem::take(&mut store.dirty_labels);
    for (&document, entry) in &store.documents {
        for tool in entry.tools.values() {
            if let ToolExecutor::Form { handle, labels, .. } = &tool.executor
                && labels.iter().any(|label| dirty.contains(label))
            {
                store
                    .dirty_forms
                    .entry(document)
                    .or_default()
                    .insert(*handle);
            }
        }
    }
    for label in dirty {
        if host.dom_host().is_connected(label)
            && let Some(control) = label_control_handle(host, label)
            && let Some(form) = form_associated_form_owner(host, control)
        {
            note_form_owner(host, form);
        }
    }
}

fn registration_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    let mut documents = {
        let host = unsafe { &mut *host_ptr };
        collect_label_owners(host);
        let store = &mut host.native_bridge_mut().web_mcp;
        store.form_registration_task_queued = false;
        std::mem::take(&mut store.dirty_forms)
            .into_iter()
            .collect::<Vec<_>>()
    };
    documents.sort_unstable_by_key(|(document, _)| document.index());
    // An observed invalidation cannot be undone by the final DOM snapshot.
    let invalidated = unsafe { &*host_ptr }
        .native_bridge()
        .web_mcp
        .pending
        .iter()
        .filter(|(_, pending)| {
            pending
                .form
                .as_ref()
                .is_some_and(|form| matches!(form.state, FormInvocationState::Invalidated))
        })
        .map(|(id, _)| *id)
        .collect::<Vec<_>>();
    for id in invalidated {
        execution::finish_error(
            scope,
            host_ptr,
            id,
            "Tool definition changed during execution",
        );
    }
    for (document, forms) in documents {
        synchronize_document(scope, host_ptr, document, forms);
    }
}

struct FormTool {
    handle: DomHandle,
    name: String,
    metadata: ToolMetadata,
    labels: Vec<DomHandle>,
    autosubmit: bool,
}

fn form_tools(
    scope: &mut v8::PinScope<'_, '_>,
    host: &PageScriptHost,
    document: DomHandle,
    forms: impl IntoIterator<Item = DomHandle>,
) -> Vec<FormTool> {
    if document_owner(host, document).is_none()
        || !host.document_scripting_enabled(document)
        || !host
            .document_permissions_policy_for_document_handle(document)
            .is_some_and(|policy| policy.tools_enabled())
    {
        return Vec::new();
    }
    let secure_url = host
        .child_browsing_context_host_for_document_handle(document)
        .and_then(|child| host.child_browsing_context_secure_context_url(child))
        .unwrap_or_else(|| host.document_url_for_handle(document));
    if !moli_url::is_potentially_trustworthy_url(&secure_url) {
        return Vec::new();
    }
    let dom = host.dom_host();
    let mut result = Vec::new();
    for handle in forms {
        if !dom.is_connected_declarative_tool_form(handle)
            || dom.owner_document_handle(handle) != Some(document)
        {
            continue;
        }
        let element = dom.node(handle).and_then(Node::as_element).expect("form");
        let (Some(name), Some(description)) = (
            element.attribute("toolname"),
            element.attribute("tooldescription"),
        ) else {
            continue;
        };
        if !moli_webmcp::is_valid_tool_name(name) {
            continue;
        }
        let mut labels = Vec::new();
        let input_schema = schema::input_schema(host, handle, &mut labels, |pattern| {
            crate::native_bridge::element::v8_pattern_is_usable(scope, pattern).is_some()
        });
        result.push(FormTool {
            handle,
            labels,
            name: name.into(),
            metadata: ToolMetadata {
                description: description.into(),
                title: element.attribute("tooltitle").unwrap_or_default().into(),
                input_schema: Some(input_schema),
                annotations: None,
            },
            autosubmit: element.has_attribute("toolautosubmit"),
        });
    }
    result
}

fn synchronize_document(
    scope: &mut v8::PinScope<'_, '_>,
    host_ptr: *mut PageScriptHost,
    document: DomHandle,
    affected_forms: HashSet<DomHandle>,
) {
    let mut forms = affected_forms.iter().copied().collect::<Vec<_>>();
    forms.sort_unstable_by(|left, right| {
        unsafe { &*host_ptr }
            .dom_host()
            .compare_handles_in_shadow_including_tree_order(*left, *right)
    });
    let mut definitions = form_tools(scope, unsafe { &*host_ptr }, document, forms);
    if definitions.is_empty()
        && !unsafe { &*host_ptr }
            .native_bridge()
            .web_mcp
            .documents
            .contains_key(&document)
    {
        return;
    }
    if document_owner(unsafe { &*host_ptr }, document).is_none() {
        return;
    }
    let context = if document == unsafe { &*host_ptr }.document_handle() {
        Some(scope.get_current_context())
    } else {
        let host = unsafe { &mut *host_ptr };
        host.child_browsing_context_host_for_document_handle(document)
            .and_then(|child| host.child_browsing_context_window_wrapper(scope, child))
            .and_then(|window| window.get_creation_context(scope))
    };
    let Some(context) = context else { return };
    let scope = &mut v8::ContextScope::new(scope, context);
    let Some(document_wrapper) =
        crate::native_bridge::wrapped_handle_value(scope, host_ptr, document)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        return;
    };
    let Some(target) = model_context_for_document(scope, document_wrapper) else {
        return;
    };
    if check_target(scope, target).is_err() {
        return;
    }
    let removed_names = {
        let mut definitions_by_handle = definitions
            .iter_mut()
            .map(|definition| (definition.handle, definition))
            .collect::<HashMap<_, _>>();
        let host = unsafe { &mut *host_ptr };
        let entry = host
            .native_bridge_mut()
            .web_mcp
            .documents
            .get_mut(&document)
            .expect("model context document");
        entry
            .tools
            .iter_mut()
            .filter_map(|(name, tool)| {
                let ToolExecutor::Form {
                    handle,
                    autosubmit,
                    labels,
                    ..
                } = &mut tool.executor
                else {
                    return None;
                };
                if !affected_forms.contains(handle) {
                    return None;
                }
                if let Some(definition) = definitions_by_handle.get_mut(handle)
                    && &definition.name == name
                    && definition.metadata == tool.metadata
                    && definition.autosubmit == *autosubmit
                {
                    // Replacing a label with identical text changes the dependency
                    // without changing the observable tool definition.
                    *labels = std::mem::take(&mut definition.labels);
                    return None;
                }
                Some(name.clone())
            })
            .collect::<Vec<_>>()
    };
    let mut changes = 0;
    for name in removed_names {
        let pending = unsafe { &*host_ptr }
            .native_bridge()
            .web_mcp
            .pending
            .iter()
            .filter(|(_, pending)| {
                pending.document == document
                    && pending.name == name
                    && pending.form.as_ref().is_some_and(|form| {
                        matches!(
                            form.state,
                            FormInvocationState::Filling
                                | FormInvocationState::Ready
                                | FormInvocationState::Invalidated
                        )
                    })
            })
            .map(|(id, _)| *id)
            .collect::<Vec<_>>();
        for id in pending {
            execution::finish_error(
                scope,
                host_ptr,
                id,
                "Tool definition changed during execution",
            );
        }
        let host = unsafe { &mut *host_ptr };
        let _ = registry::take_tool(host, document, name);
        changes += 1;
    }
    for definition in definitions {
        let host = unsafe { &mut *host_ptr };
        if host.native_bridge().web_mcp.documents[&document]
            .tools
            .contains_key(&definition.name)
        {
            continue;
        }
        let backend_node_id = host.renderer_backend_node_id_for_live_handle(definition.handle);
        let tool = RegisteredTool {
            metadata: definition.metadata,
            stack_trace: None,
            exposed_to: Vec::new(),
            executor: ToolExecutor::Form {
                handle: definition.handle,
                labels: definition.labels,
                autosubmit: definition.autosubmit,
                backend_node_id,
            },
        };
        registry::insert_tool(host, document, definition.name, tool);
        changes += 1;
    }
    if changes > 0 {
        let origin = unsafe { &*host_ptr }.native_bridge().web_mcp.documents[&document]
            .origin
            .clone();
        for _ in 0..changes {
            events::queue_tool_change(scope, host_ptr, document, &origin, &[]);
        }
    }
}
