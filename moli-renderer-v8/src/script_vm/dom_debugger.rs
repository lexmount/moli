use crate::event_type::{EventType, EventTypeKey};
use std::pin::pin;

use anyhow::{Context, Result};

use super::{ScriptVm, inspector::wrap_remote_object};
use crate::{
    context_bootstrap::{
        SimpleObjectEventListenerInspectorSnapshot,
        simple_event_target_inspector_listener_snapshots,
    },
    document_runtime::{DomHandle, EventTargetHandle},
    host::ListenerDispatch,
    native_bridge::{
        OwnerDispatchScope, PageScriptHost, isolated_window_world_for_context,
        node_runtime_and_handle_from_object,
    },
    runtime::{RendererDomDebuggerEventListener, RendererDomDebuggerEventListenersResolution},
    util::{context_host_ptr_from_global_bridge, v8str},
};

enum ListenerQuery {
    CommandLine,
    DomDebugger { depth: i32, pierce: bool },
}

struct RootedEventListenerSnapshot<'s> {
    event_type: EventType,
    original: v8::Local<'s, v8::Value>,
    function: v8::Local<'s, v8::Function>,
    use_capture: bool,
    passive: bool,
    once: bool,
    backend_node_id: Option<u32>,
}

impl ScriptVm {
    pub(crate) fn dom_debugger_event_listeners(
        &mut self,
        inspector_session_id: Option<&str>,
        object_id: &str,
        depth: i32,
        pierce: bool,
    ) -> Result<RendererDomDebuggerEventListenersResolution> {
        let context_ptr = self.ensure_main_world()?.context_ptr();
        let context_host = self._context_host.clone();
        let page_inspector = &self.page_inspector;
        let renderer_document_isolate = self.renderer_document_isolate.clone();
        renderer_document_isolate
            .with_entered_renderer_document_isolate_and_inspector_mut(|isolate, inspector| {
                let scope = pin!(v8::HandleScope::new(isolate));
                let scope = &mut scope.init();
                let default_context = unsafe { v8::Local::new(scope, &*context_ptr) };
                let scope = &mut v8::ContextScope::new(scope, default_context);
                let host_ptr: *mut PageScriptHost = (*context_host).as_ptr();
                page_inspector.with_native_frontend_session(
                    inspector,
                    inspector_session_id,
                    |session| {
                        let (value, source_context, object_group) = match session.unwrap_object(
                            scope,
                            v8::inspector::StringView::from(object_id.as_bytes()),
                        ) {
                            Ok(unwrapped) => unwrapped,
                            Err(error) => {
                                return Ok(RendererDomDebuggerEventListenersResolution::InvalidRemoteObjectId(
                                    inspector_error_message(error),
                                ));
                            }
                        };
                        let object_group = object_group
                            .as_ref()
                            .map(|group| format!("{}", group.string()))
                            .unwrap_or_default();
                        let scope = &mut v8::ContextScope::new(scope, source_context);
                        let Ok(source_object) = v8::Local::<v8::Object>::try_from(value)
                        else {
                            return Ok(RendererDomDebuggerEventListenersResolution::Found(
                                Vec::new(),
                            ));
                        };

                        let mut snapshots = rooted_event_listener_snapshots(
                            scope,
                            host_ptr,
                            source_object,
                            source_context,
                            ListenerQuery::DomDebugger { depth, pierce },
                        );
                        // Chromium performs a stable two-pass partition: all capture
                        // listeners first, while preserving node traversal and target-local
                        // listener order inside each partition.
                        snapshots.sort_by_key(|snapshot| !snapshot.use_capture);

                        let mut listeners = Vec::with_capacity(snapshots.len());
                        for snapshot in snapshots {
                            let function = snapshot.function;
                            let handler = if object_group.is_empty() {
                                None
                            } else {
                                Some(
                                    wrap_remote_object(
                                        scope,
                                        session,
                                        source_context,
                                        function.into(),
                                        &object_group,
                                    )
                                    .context("failed to wrap Inspector event listener handler")?,
                                )
                            };
                            let original_handler = if object_group.is_empty() {
                                None
                            } else {
                                Some(
                                    wrap_remote_object(
                                        scope,
                                        session,
                                        source_context,
                                        snapshot.original,
                                        &object_group,
                                    )
                                    .context("failed to wrap Inspector event listener object")?,
                                )
                            };
                            listeners.push(RendererDomDebuggerEventListener {
                                event_type: snapshot.event_type.as_str_lossy().to_owned(),
                                use_capture: snapshot.use_capture,
                                passive: snapshot.passive,
                                once: snapshot.once,
                                script_id: function.script_id().to_string(),
                                line_number: function
                                    .get_script_line_number()
                                    .and_then(|line| i32::try_from(line).ok())
                                    .unwrap_or(-1),
                                column_number: function
                                    .get_script_column_number()
                                    .and_then(|column| i32::try_from(column).ok())
                                    .unwrap_or(-1),
                                handler,
                                original_handler,
                                backend_node_id: snapshot.backend_node_id,
                            });
                        }
                        Ok(RendererDomDebuggerEventListenersResolution::Found(
                            listeners,
                        ))
                    },
                )
            })
    }
}

pub(super) fn get_event_listeners<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if args.length() == 0 {
        return;
    }
    let result = v8::Object::new(scope);
    rv.set(result.into());
    let (Ok(target), Some(host)) = (
        v8::Local::<v8::Object>::try_from(args.get(0)),
        context_host_ptr_from_global_bridge(scope),
    ) else {
        return;
    };
    let context = scope.get_current_context();
    let snapshots =
        rooted_event_listener_snapshots(scope, host, target, context, ListenerQuery::CommandLine);
    if snapshots.is_empty() {
        return;
    }
    // Both registries group a target's listeners by type in registration order.
    // Only the DOMDebugger protocol response partitions them by capture.
    let keys =
        ["listener", "useCapture", "passive", "once", "type"].map(|key| v8str(scope, key).into());
    let prototype = result
        .get_prototype(scope)
        .expect("ordinary object prototype");
    for group in snapshots.chunk_by(|a, b| a.event_type == b.event_type) {
        let Some(event_type) = group[0].event_type.to_v8(scope) else {
            return;
        };
        let mut entries = Vec::with_capacity(group.len());
        for snapshot in group {
            let values = [
                snapshot.original,
                v8::Boolean::new(scope, snapshot.use_capture).into(),
                v8::Boolean::new(scope, snapshot.passive).into(),
                v8::Boolean::new(scope, snapshot.once).into(),
                event_type.into(),
            ];
            let entry = v8::Object::with_prototype_and_properties(scope, prototype, &keys, &values);
            entries.push(entry.into());
        }
        let listeners = v8::Array::new_with_elements(scope, &entries);
        // Event names such as "__proto__" must become ordinary own properties.
        result.create_data_property(scope, event_type.into(), listeners.into());
    }
}

fn rooted_event_listener_snapshots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    source_object: v8::Local<'s, v8::Object>,
    source_context: v8::Local<'s, v8::Context>,
    query: ListenerQuery,
) -> Vec<RootedEventListenerSnapshot<'s>> {
    let target = if let Ok((runtime_ptr, root)) =
        node_runtime_and_handle_from_object(scope, source_object)
        && runtime_ptr == host_ptr
        && unsafe { &*host_ptr }.dom_host().node(root).is_some()
    {
        // A node can be adopted or reached through a different frame's wrapper.
        // Match its current document before resolving any lazy handlers.
        if !matches!(query, ListenerQuery::DomDebugger { pierce: true, .. }) {
            let host = unsafe { &*host_ptr };
            let Some(identity) =
                host.window_execution_context_identity_for_v8_context(scope, source_context)
            else {
                return Vec::new();
            };
            if host.document_execution_context_for_node(root) != Some(identity.into()) {
                return Vec::new();
            }
        }
        Some(EventTargetHandle::Node(root))
    } else if source_object.strict_equals(source_context.global(scope).into()) {
        let host = unsafe { &*host_ptr };
        match host
            .window_execution_context_identity_for_v8_context(scope, source_context)
            .map(|identity| identity.dispatch_scope())
        {
            Some(OwnerDispatchScope::Child(child_handle)) => host
                .current_child_window_event_target(child_handle)
                .map(EventTargetHandle::ChildWindow),
            Some(OwnerDispatchScope::Top | OwnerDispatchScope::LightweightPopup(_)) => {
                Some(EventTargetHandle::Window)
            }
            None => None,
        }
    } else {
        if source_object.get_creation_context(scope) != Some(source_context) {
            return Vec::new();
        }
        let snapshots = simple_event_target_inspector_listener_snapshots(scope, source_object);
        return rooted_simple_event_listener_snapshots(scope, snapshots, source_context);
    };
    let Some(target) = target else {
        return Vec::new();
    };
    let dispatch = ListenerDispatch::new(scope, host_ptr);
    let (targets, pierce) = match (target, query) {
        (EventTargetHandle::Node(root), ListenerQuery::DomDebugger { depth, pierce }) => (
            node_listener_targets(unsafe { &mut *host_ptr }, root, depth, pierce),
            pierce,
        ),
        _ => (vec![(target, None)], false),
    };
    targets
        .into_iter()
        .flat_map(|(target, backend_node_id)| {
            rooted_registered_event_listener_snapshots(
                scope,
                &dispatch,
                target,
                source_context,
                pierce,
                backend_node_id,
            )
        })
        .collect()
}

// Capture traversal order before handleEvent getters can mutate the tree.
fn node_listener_targets(
    host: &mut PageScriptHost,
    root: DomHandle,
    depth: i32,
    pierce: bool,
) -> Vec<(EventTargetHandle, Option<u32>)> {
    let depth = if depth < 0 { i32::MAX } else { depth };
    let mut pending = vec![(root, depth)];
    let mut targets = Vec::new();
    while let Some((node, remaining_depth)) = pending.pop() {
        if host.dom_host().node(node).is_none() {
            continue;
        }
        let backend_node_id = host.renderer_backend_node_id_for_live_handle(node);
        targets.push((EventTargetHandle::Node(node), backend_node_id));
        if remaining_depth <= 1 {
            continue;
        }
        let child_depth = remaining_depth - 1;
        let children = host.dom_host().child_handles(node).collect::<Vec<_>>();
        for child in children.into_iter().rev() {
            pending.push((child, child_depth));
        }
        if pierce {
            if let Some(shadow_root) = host.dom_host().shadow_root_handle(node) {
                pending.push((shadow_root, child_depth));
            }
            if let Some(child_document) = host.child_browsing_context_document_handle(node) {
                pending.push((child_document, child_depth));
            }
        }
    }
    targets
}

fn rooted_registered_event_listener_snapshots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dispatch: &ListenerDispatch,
    path_target: EventTargetHandle,
    source_context: v8::Local<'s, v8::Context>,
    report_for_all_contexts: bool,
    backend_node_id: Option<u32>,
) -> Vec<RootedEventListenerSnapshot<'s>> {
    let source_world = isolated_window_world_for_context(source_context);
    let (host_ptr, target) = dispatch.location(path_target);
    unsafe { &mut *host_ptr }.ensure_inline_handlers(target);
    if report_for_all_contexts || source_world.is_none() {
        // Compilation can run script. Re-read each entry and take the final
        // snapshot only after resolving the pending main-world handlers.
        for event_type in unsafe { &*host_ptr }.events.uncompiled_handlers(target) {
            // Blink's Inspector does not expose pending Window promise
            // rejection attributes. Leave them lazy for the DOM getter or
            // dispatch. Installed callbacks still participate in the live lookup.
            if target.is_window()
                && matches!(
                    event_type.as_str(),
                    Some("rejectionhandled" | "unhandledrejection")
                )
            {
                continue;
            }
            let (host_ptr, target) = dispatch.location(path_target);
            if let Some(crate::host::HandlerValue::Uncompiled(_)) = unsafe { &*host_ptr }
                .events
                .handler(target, &event_type, None)
                && let Some(name) = event_type.as_str()
            {
                crate::native_bridge::element::compile_inline_handler(
                    scope, host_ptr, target, name,
                );
            }
        }
    }
    // Reading handleEvent can remove, replace or move a later listener.
    // Use the same registration identity and live lookup as dispatch.
    let (host_ptr, target) = dispatch.location(path_target);
    let ids = unsafe { &*host_ptr }.events.inspector_listener_ids(target);
    ids.into_iter()
        .filter_map(|(event_type, id)| {
            let (host_ptr, target) = dispatch.location(path_target);
            let host = unsafe { &*host_ptr };
            let entry = host.events.registration(target, &event_type, id)?;
            if !report_for_all_contexts && entry.world != source_world {
                return None;
            }
            let original = host.event_callback_value(scope, entry.callback_id()?)?;
            let callback = v8::Local::<v8::Object>::try_from(original).ok()?;
            let function = effective_listener_function(scope, callback)?;
            Some(RootedEventListenerSnapshot {
                event_type,
                original,
                function,
                use_capture: entry.capture,
                passive: entry.passive,
                once: entry.once,
                backend_node_id,
            })
        })
        .collect()
}

fn rooted_simple_event_listener_snapshots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshots: Vec<SimpleObjectEventListenerInspectorSnapshot<'s>>,
    source_context: v8::Local<'s, v8::Context>,
) -> Vec<RootedEventListenerSnapshot<'s>> {
    let source_world = isolated_window_world_for_context(source_context);
    let mut recheck = false;
    snapshots
        .into_iter()
        .filter_map(|snapshot| {
            let (event_type, listener) = snapshot.resolve(scope, recheck)?;
            if isolated_window_world_for_context(listener.incumbent_context) != source_world {
                return None;
            }
            // Only object listeners require a potentially reentrant property read.
            recheck |= !listener.is_callable || listener.handler_slot.is_some();
            let function = effective_listener_function(scope, listener.callback?)?;
            Some(RootedEventListenerSnapshot {
                event_type,
                original: if listener.handler_slot.is_some() {
                    listener.callback?.into()
                } else {
                    listener.original
                },
                function,
                use_capture: listener.capture,
                passive: listener.passive,
                once: listener.once,
                backend_node_id: None,
            })
        })
        .collect()
}

fn effective_listener_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    callback: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Function>> {
    if callback.is_callable() {
        return v8::Local::<v8::Function>::try_from(callback).ok();
    }

    let try_catch = pin!(v8::TryCatch::new(scope));
    let scope = &mut try_catch.init();
    callback
        .get(scope, v8str(scope, "handleEvent").into())
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
}

fn inspector_error_message(error: v8::UniquePtr<v8::inspector::StringBuffer>) -> String {
    error
        .as_ref()
        .map(|error| format!("{}", error.string()))
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| "Invalid remote object id".to_owned())
}
