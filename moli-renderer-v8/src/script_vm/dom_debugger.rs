use std::pin::pin;

use anyhow::{Context, Result};

use super::{ScriptVm, inspector::wrap_remote_object};
use crate::{
    context_bootstrap::{
        SimpleObjectEventListenerInspectorSnapshot,
        simple_event_target_inspector_listener_snapshots,
    },
    document_runtime::{DomHandle, EventTargetHandle},
    host::{EventListenerInspectorSnapshot, ListenerRegistrationKind},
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

struct RootedEventListenerSnapshot {
    event_type: String,
    original: v8::Global<v8::Value>,
    callback: v8::Global<v8::Object>,
    is_callable: bool,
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
                            let Some(function) = effective_listener_function(scope, &snapshot)
                            else {
                                continue;
                            };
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
                                let original = v8::Local::new(scope, &snapshot.original);
                                Some(
                                    wrap_remote_object(
                                        scope,
                                        session,
                                        source_context,
                                        original,
                                        &object_group,
                                    )
                                    .context("failed to wrap Inspector event listener object")?,
                                )
                            };
                            listeners.push(RendererDomDebuggerEventListener {
                                event_type: snapshot.event_type,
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
        let Some(event_type) = v8::String::new(scope, &group[0].event_type) else {
            return;
        };
        let mut entries = Vec::with_capacity(group.len());
        for snapshot in group {
            if effective_listener_function(scope, snapshot).is_none() {
                continue;
            }
            let values = [
                v8::Local::new(scope, &snapshot.original),
                v8::Boolean::new(scope, snapshot.use_capture).into(),
                v8::Boolean::new(scope, snapshot.passive).into(),
                v8::Boolean::new(scope, snapshot.once).into(),
                event_type.into(),
            ];
            let entry = v8::Object::with_prototype_and_properties(scope, prototype, &keys, &values);
            entries.push(entry.into());
        }
        if !entries.is_empty() {
            let listeners = v8::Array::new_with_elements(scope, &entries);
            // Event names such as "__proto__" must become ordinary own properties.
            result.create_data_property(scope, event_type.into(), listeners.into());
        }
    }
}

fn rooted_event_listener_snapshots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host_ptr: *mut PageScriptHost,
    source_object: v8::Local<'s, v8::Object>,
    source_context: v8::Local<'s, v8::Context>,
    query: ListenerQuery,
) -> Vec<RootedEventListenerSnapshot> {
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
    crate::native_bridge::element::prepare_inspected_event_handlers(
        scope,
        host_ptr,
        target,
        source_object,
    );
    if let (EventTargetHandle::Node(root), ListenerQuery::DomDebugger { depth, pierce }) =
        (target, query)
    {
        return rooted_node_event_listener_snapshots(
            scope,
            unsafe { &mut *host_ptr },
            root,
            source_context,
            depth,
            pierce,
        );
    }
    let host = unsafe { &*host_ptr };
    rooted_registered_event_listener_snapshots(
        scope,
        host,
        host_listener_snapshots(host, target),
        source_context,
        false,
        None,
    )
}

fn rooted_node_event_listener_snapshots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &mut PageScriptHost,
    root: DomHandle,
    source_context: v8::Local<'s, v8::Context>,
    depth: i32,
    pierce: bool,
) -> Vec<RootedEventListenerSnapshot> {
    let depth = if depth < 0 { i32::MAX } else { depth };
    let mut pending = vec![(root, depth)];
    let mut snapshots = Vec::new();
    while let Some((node, remaining_depth)) = pending.pop() {
        if host.dom_host().node(node).is_none() {
            continue;
        }
        let backend_node_id = host.renderer_backend_node_id_for_live_handle(node);
        snapshots.extend(rooted_registered_event_listener_snapshots(
            scope,
            host,
            host.inspector_event_listener_snapshots(EventTargetHandle::Node(node)),
            source_context,
            pierce,
            backend_node_id,
        ));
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
    snapshots
}

fn host_listener_snapshots(
    host: &PageScriptHost,
    target: EventTargetHandle,
) -> Vec<EventListenerInspectorSnapshot> {
    match target {
        EventTargetHandle::ChildWindow(target) => {
            host.child_window_inspector_listener_snapshots(target)
        }
        EventTargetHandle::Window | EventTargetHandle::Node(_) => {
            host.inspector_event_listener_snapshots(target)
        }
    }
}

fn rooted_registered_event_listener_snapshots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    host: &PageScriptHost,
    snapshots: Vec<EventListenerInspectorSnapshot>,
    source_context: v8::Local<'s, v8::Context>,
    report_for_all_contexts: bool,
    backend_node_id: Option<u32>,
) -> Vec<RootedEventListenerSnapshot> {
    let source_world = isolated_window_world_for_context(source_context);
    snapshots
        .into_iter()
        .filter_map(|snapshot| {
            if !report_for_all_contexts {
                // A borrowed function runs in its own realm. Visibility follows
                // the IDL setter or the incumbent world of addEventListener.
                let world = match snapshot.registration_kind {
                    ListenerRegistrationKind::EventHandlerProperty(world) => world,
                    ListenerRegistrationKind::EventListener => isolated_window_world_for_context(
                        host.event_callback_incumbent_context(scope, snapshot.callback_id)?,
                    ),
                };
                if world != source_world {
                    return None;
                }
            }
            let original = host.event_callback_value(scope, snapshot.callback_id)?;
            let callback = v8::Local::<v8::Object>::try_from(original).ok()?;
            Some(RootedEventListenerSnapshot {
                event_type: snapshot.event_type,
                original: v8::Global::new(scope, original),
                callback: v8::Global::new(scope, callback),
                is_callable: callback.is_callable(),
                use_capture: snapshot.capture,
                passive: snapshot.passive,
                once: snapshot.once,
                backend_node_id,
            })
        })
        .collect()
}

fn rooted_simple_event_listener_snapshots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshots: Vec<SimpleObjectEventListenerInspectorSnapshot<'s>>,
    source_context: v8::Local<'s, v8::Context>,
) -> Vec<RootedEventListenerSnapshot> {
    let source_world = isolated_window_world_for_context(source_context);
    snapshots
        .into_iter()
        .filter_map(|snapshot| {
            if isolated_window_world_for_context(snapshot.incumbent_context) != source_world {
                return None;
            }
            Some(RootedEventListenerSnapshot {
                event_type: snapshot.event_type,
                original: v8::Global::new(scope, snapshot.original),
                callback: v8::Global::new(scope, snapshot.callback),
                is_callable: snapshot.is_callable,
                use_capture: snapshot.capture,
                passive: snapshot.passive,
                once: snapshot.once,
                backend_node_id: None,
            })
        })
        .collect()
}

fn effective_listener_function<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    snapshot: &RootedEventListenerSnapshot,
) -> Option<v8::Local<'s, v8::Function>> {
    let callback = v8::Local::new(scope, &snapshot.callback);
    if snapshot.is_callable {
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
