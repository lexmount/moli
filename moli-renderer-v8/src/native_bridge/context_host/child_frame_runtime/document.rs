use super::super::{PageScriptHost, WindowExecutionContextOwner};
use super::document_slots::sync_child_document_window_slots;
use crate::context_bootstrap::bind_current_child_window_document;
use crate::document_runtime::DomHandle;
use crate::document_script_scheduler::FrameDocumentClassicScriptSchedulerWork;
use crate::dom::native::Node;
use crate::dom_parser::DOM_PARSER_FOREIGN_NODE_SLOT;
use crate::native_bridge::{
    OwnerDispatchScope, document::detached_native_handle_for_runtime,
    node::remove_child_to_current_reaction_queue, throw_dom_exception,
};
use crate::util::{context_host_ptr_from_global_bridge, set_private_value, v8str};
use url::Url;

pub(crate) const CHILD_DOCUMENT_CONTEXT_HANDLE_SLOT: &str = "__lmChildDocumentContextHandle";

impl PageScriptHost {
    pub(in crate::native_bridge::context_host) fn existing_child_browsing_context_document_wrapper<
        's,
    >(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let document = self.child_browsing_context_document_handle(handle)?;
        let owner = self.current_child_document_task_owner(handle)?;
        // A stable WindowProxy can be parked on a facade between LocalWindow
        // generations. Only the current Document's registered execution realm
        // can create its wrapper; lifecycle work must not initialize a realm.
        let (_, context) = self.window_execution_context(
            scope,
            WindowExecutionContextOwner::Frame(owner.local_window_id),
            OwnerDispatchScope::Child(handle),
        )?;
        let scope = &mut v8::ContextScope::new(scope, context);
        let host_ptr = self as *mut PageScriptHost;
        // Removal callbacks still belong to the retiring Document even after
        // its frame element was disconnected. Refreshing the frame here would
        // discard that owner before its lifecycle listeners can run.
        self.native_bridge_mut()
            .wrap_handle(scope, host_ptr, document)
    }

    pub(crate) fn frame_owner_content_document_wrapper<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.refresh_child_browsing_context(scope, handle);
        if !self.frame_owner_can_access_content_document(handle) {
            return None;
        }
        // Materialize the authorized target directly. Public Window getters
        // would check the native callback's realm instead of the node Document.
        self.ensure_prebootstrapped_child_default_context(scope, handle)
            .ok()?;
        if let Some(window) = self.existing_child_browsing_context_window_wrapper(scope, handle) {
            self.set_cached_detached_iframe_content_window(scope, handle, window);
        }
        let document = self.child_browsing_context_document_wrapper(scope, handle)?;
        self.set_cached_detached_iframe_content_document(scope, handle, document);
        Some(document)
    }

    fn child_browsing_context_has_uncommitted_navigation_seed(&self, handle: DomHandle) -> bool {
        let Some(entry) = self.child_browsing_contexts.get(&handle) else {
            return false;
        };
        entry.has_uncommitted_navigation_seed()
    }

    fn child_document_active_parser_was_aborted(&self, handle: DomHandle) -> bool {
        self.child_browsing_context_document_handle(handle)
            .and_then(|document| self.dom_host().node(document))
            .and_then(Node::as_document)
            .is_some_and(|document| document.active_parser_was_aborted())
    }

    pub(crate) fn abort_child_document_parser_for_navigation(&mut self, handle: DomHandle) {
        if !self.child_document_parser_is_active(handle) {
            return;
        }
        if let Some(document) = self.child_browsing_context_document_handle(handle)
            && let Some(document) = self
                .dom_host_mut()
                .node_mut(document)
                .and_then(|node| node.data_mut().as_document_mut())
        {
            document.mark_active_parser_aborted();
        }
        self.cancel_child_document_script_work(handle);
    }

    pub(crate) fn child_browsing_context_document_wrapper<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        let (document, ready_work) =
            self.child_browsing_context_document_wrapper_with_ready_work(scope, handle);
        for work in ready_work {
            self.push_child_document_script_ready_input(work);
        }
        document
    }

    pub(crate) fn child_browsing_context_document_wrapper_with_ready_work<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> (
        Option<v8::Local<'s, v8::Object>>,
        Vec<FrameDocumentClassicScriptSchedulerWork>,
    ) {
        let mut ready_work = self
            .refresh_child_browsing_context(scope, handle)
            .into_iter()
            .collect::<Vec<_>>();
        let current_context = scope.get_current_context();
        // Refresh can commit a new Document while native synchronization still
        // runs in the outgoing child Context. A frame handle survives that
        // navigation; only its exact current Window/Realm can wrap the new DOM.
        let current_realm_is_child = self
            .window_execution_context_identity_for_access_check(current_context)
            .is_some_and(|identity| {
                identity.dispatch_scope() == OwnerDispatchScope::Child(handle)
                    && self.window_execution_context_identity_is_current(identity)
            });
        let context = if current_realm_is_child {
            current_context
        } else {
            let context = self
                .current_child_document_task_owner(handle)
                .and_then(|owner| {
                    self.window_execution_context(
                        scope,
                        WindowExecutionContextOwner::Frame(owner.local_window_id),
                        OwnerDispatchScope::Child(handle),
                    )
                });
            let Some((_, context)) = context else {
                // Lifecycle bookkeeping can run before an initial empty frame needs
                // a realm. Defer its wrapper instead of creating it in the caller's realm.
                return (None, ready_work);
            };
            context
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let live_window = self.child_window_proxy_records.live_window(scope, handle);
        let current_global = scope.get_current_context().global(scope);
        let window = live_window.filter(|window| window.strict_equals(current_global.into()));
        if let Some(document_handle) =
            self.child_browsing_context_document_handle(handle)
                .filter(|document_handle| {
                    self.dom_host()
                        .node(*document_handle)
                        .is_some_and(Node::is_document)
                })
        {
            let host_ptr = self as *mut PageScriptHost;
            let Some(document) =
                self.native_bridge_mut()
                    .wrap_handle(scope, host_ptr, document_handle)
            else {
                return (None, ready_work);
            };
            self.clear_child_browsing_context_live_foreign_pairings(scope, document_handle);
            initialize_child_document_context(scope, document, handle);
            if let Some(window) = window {
                let _ = bind_current_child_window_document(scope, self, handle, document);
                sync_child_document_window_slots(
                    scope,
                    document,
                    window,
                    !self.child_browsing_context_has_uncommitted_navigation_seed(handle),
                );
                // bind_current_child_window_document publishes through the
                // private slot used by the unforgeable Window.document getter.
                // Redefining that public property can run a different realm's
                // access check and must not replace the native accessor.
            }
            ready_work.extend(
                self.sync_child_browsing_context_subtree_into_ready_work(scope, document_handle),
            );
            return (Some(document), ready_work);
        }
        (None, ready_work)
    }

    fn clear_child_browsing_context_live_foreign_pairings(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        document_handle: DomHandle,
    ) {
        let mut stack = vec![document_handle];
        while let Some(current) = stack.pop() {
            let children = self.dom_host().child_handles(current).collect::<Vec<_>>();
            stack.extend(children);
            if let Some(wrapper) = self
                .native_bridge_mut()
                .cached_handle_wrapper(scope, current)
            {
                let undefined = v8::undefined(scope);
                set_private_value(
                    scope,
                    wrapper,
                    DOM_PARSER_FOREIGN_NODE_SLOT,
                    undefined.into(),
                );
            }
        }
    }

    pub(crate) fn cached_detached_iframe_content_document<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.child_window_proxy_records
            .detached_content_document(scope, handle)
    }

    pub(crate) fn set_cached_detached_iframe_content_document(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        document: v8::Local<'_, v8::Object>,
    ) {
        self.child_window_proxy_records
            .set_detached_content_document(scope, handle, document);
    }

    pub(crate) fn cached_detached_iframe_content_window<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Object>> {
        self.child_window_proxy_records
            .detached_content_window(scope, handle)
    }

    pub(crate) fn set_cached_detached_iframe_content_window(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        window: v8::Local<'_, v8::Object>,
    ) {
        self.child_window_proxy_records
            .set_detached_content_window(scope, handle, window);
    }

    #[cfg(test)]
    pub(crate) fn detached_content_surface_cache_counts_for_test(&self) -> [usize; 6] {
        self.child_window_proxy_records
            .detached_content_surface_cache_counts_for_test()
    }

    pub(crate) fn prune_collected_iframe_content_surfaces(&mut self) {
        self.child_window_proxy_records
            .prune_collected_detached_content_surfaces();
    }

    pub(crate) fn clear_cached_detached_iframe_content_surfaces(&mut self, handle: DomHandle) {
        self.child_window_proxy_records
            .clear_detached_content_surfaces(handle);
    }

    pub(in crate::native_bridge::context_host) fn child_browsing_context_committed_document_url(
        &self,
        handle: DomHandle,
    ) -> Option<Url> {
        let entry = self.child_browsing_contexts.get(&handle)?;
        let committed_seed = entry.committed_navigation_entry_seed();
        committed_seed
            .entries
            .iter()
            .find(|entry_snapshot| entry_snapshot.history_index == committed_seed.current_index)
            .and_then(|entry_snapshot| Url::parse(&entry_snapshot.url).ok())
            .or_else(|| self.child_browsing_context_current_url(handle))
    }

    pub(crate) fn sync_child_browsing_context_document_url(
        &mut self,
        _scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) {
        let Some(url) = self.child_browsing_context_committed_document_url(handle) else {
            return;
        };
        if let Some(document_handle) = self.child_browsing_context_document_handle(handle) {
            let _ = self.set_dom_document_url_for_handle(document_handle, url.clone());
            // Navigation initiators read the current frame owner, while DOM
            // getters read the native Document. Publish the same committed URL
            // to both, preserving any explicit document base URL.
            let base_url = self.document_base_url_for_handle(document_handle);
            let _ = self
                .frame_owner_store
                .update_current_child_document_urls(handle, url, base_url);
        }
    }
}

fn child_document_native_handle_for_runtime<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    runtime_ptr: *mut PageScriptHost,
    document: v8::Local<'s, v8::Object>,
) -> Option<DomHandle> {
    if let Some(handle) = detached_native_handle_for_runtime(scope, runtime_ptr, document) {
        return Some(handle);
    }
    let Ok((object_runtime_ptr, handle)) =
        crate::native_bridge::node::node_runtime_and_handle_from_object(scope, document)
    else {
        return None;
    };
    if object_runtime_ptr != runtime_ptr {
        return None;
    }
    unsafe { &*runtime_ptr }
        .dom_host()
        .node(handle)
        .is_some_and(Node::is_document)
        .then_some(handle)
}

fn initialize_child_document_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
    handle: DomHandle,
) {
    let handle_value = v8::BigInt::new_from_u64(scope, handle.index() as u64).into();
    set_private_value(
        scope,
        document,
        CHILD_DOCUMENT_CONTEXT_HANDLE_SLOT,
        handle_value,
    );
    if let Some(runtime_ptr) = context_host_ptr_from_global_bridge(scope)
        && let Some(document_handle) =
            child_document_native_handle_for_runtime(scope, runtime_ptr, document)
    {
        let runtime = unsafe { &mut *runtime_ptr };
        if !runtime.dom_host().is_connected(document_handle) {
            runtime
                .dom_host_mut()
                .mark_subtree_connected_preserving_owner_document(document_handle);
        }
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn write_child_document_stream<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        host_ptr: *mut PageScriptHost,
        child_handle: DomHandle,
        document_handle: DomHandle,
        document: v8::Local<'s, v8::Object>,
        chunk: String,
    ) {
        debug_assert!(std::ptr::eq(host_ptr, self));
        crate::custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
            let host = unsafe { &mut *host_ptr };
            if host.child_document_active_parser_was_aborted(child_handle) {
                return;
            }
            let has_open_stream = host
                .frame_owner_store
                .current_child_document_owner(child_handle)
                .is_some_and(|owner| host.child_document_parsers.has_open_stream(owner));
            if host.has_ignore_destructive_writes_counter(document_handle)
                && !has_open_stream
                && !host.child_document_is_executing_parser_script(document_handle)
            {
                return;
            }
            let script_context = if host.child_document_parser_is_active(child_handle) {
                match host.ensure_prebootstrapped_child_default_context(scope, child_handle) {
                    Ok(context) => context,
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            child_handle = child_handle.index(),
                            "failed to enter the child LocalWindow context for document.write"
                        );
                        return;
                    }
                }
            } else {
                if host.has_document_unload_counter(document_handle)
                    || !host.check_document_open_origin(scope, document)
                {
                    return;
                }
                let entry_document = host.document_open_entry_document(scope);
                let Some(context) = Self::begin_child_document_stream_replacement(
                    scope,
                    host_ptr,
                    child_handle,
                    document_handle,
                    entry_document,
                ) else {
                    return;
                };
                context
            };
            let _ = unsafe { &mut *host_ptr }.pump_child_document_write_parser(
                scope,
                script_context,
                child_handle,
                document_handle,
                Some(chunk),
                false,
            );
        });
    }

    pub(in crate::native_bridge) fn close_child_document_stream(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        child_handle: DomHandle,
        document_handle: DomHandle,
    ) {
        debug_assert!(std::ptr::eq(host_ptr, self));
        crate::custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
            let host = unsafe { &mut *host_ptr };
            if host.child_document_active_parser_was_aborted(child_handle) {
                return;
            }
            // Only script-created streams accept EOF from document.close().
            if !host
                .frame_owner_store
                .current_child_document_owner(child_handle)
                .is_some_and(|owner| host.child_document_parsers.has_open_stream(owner))
            {
                return;
            }
            let script_context =
                match host.ensure_prebootstrapped_child_default_context(scope, child_handle) {
                    Ok(context) => context,
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            child_handle = child_handle.index(),
                            "failed to enter the child LocalWindow context for document.close"
                        );
                        return;
                    }
                };
            let _ = unsafe { &mut *host_ptr }.pump_child_document_write_parser(
                scope,
                script_context,
                child_handle,
                document_handle,
                None,
                true,
            );
        });
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn redirect_child_document_open_to_window_open<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
        document: v8::Local<'s, v8::Object>,
        args: &v8::FunctionCallbackArguments<'s>,
        rv: &mut v8::ReturnValue<'_, v8::Value>,
    ) {
        let Some(default_view) = child_document_default_view(scope, document) else {
            throw_dom_exception(
                scope,
                "InvalidAccessError",
                15,
                "Document has no associated window.",
            );
            return;
        };
        let raw_url = args
            .get(0)
            .to_string(scope)
            .map(|value| value.to_rust_string_lossy(scope))
            .unwrap_or_default();
        let target_name = args
            .get(1)
            .to_string(scope)
            .map(|value| value.to_rust_string_lossy(scope))
            .unwrap_or_default();
        if target_name == "_self" {
            let target = if raw_url.trim().is_empty() {
                Url::parse("about:blank").expect("static about:blank should parse")
            } else {
                self.resolve_child_browsing_context_url(handle, raw_url.trim())
            };
            let _ = self.navigate_child_browsing_context_to_url(scope, handle, target.as_str());
        }

        rv.set(default_view.into());
    }
}

fn child_document_default_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    document: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    document
        .get(scope, v8str(scope, "defaultView").into())
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
}

impl PageScriptHost {
    pub(in crate::native_bridge) fn begin_child_document_stream_replacement<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        host_ptr: *mut PageScriptHost,
        child_handle: DomHandle,
        document_handle: DomHandle,
        entry_document: Option<DomHandle>,
    ) -> Option<v8::Local<'s, v8::Context>> {
        if unsafe { &*host_ptr }.child_browsing_context_document_handle(child_handle)
            != Some(document_handle)
        {
            return None;
        }
        if unsafe { &*host_ptr }.has_document_unload_counter(document_handle) {
            return None;
        }
        if unsafe { &*host_ptr }.child_document_active_parser_was_aborted(child_handle) {
            tracing::debug!(
                ?child_handle,
                ?document_handle,
                "ignored child document stream replacement after parser abort"
            );
            return None;
        }
        let script_context = match unsafe { &mut *host_ptr }
            .ensure_prebootstrapped_child_default_context(scope, child_handle)
        {
            Ok(context) => context,
            Err(error) => {
                tracing::warn!(
                    %error,
                    child_handle = child_handle.index(),
                    ?document_handle,
                    "child document replacement preflight could not materialize its LocalWindow context"
                );
                return None;
            }
        };
        if unsafe { &*host_ptr }.child_document_is_executing_parser_script(document_handle) {
            return Some(script_context);
        }
        let has_ongoing_navigation = unsafe { &*host_ptr }
            .child_browsing_contexts
            .get(&child_handle)
            .is_some_and(|entry| entry.has_pending_navigation_or_document_load())
            && !unsafe { &*host_ptr }
                .child_browsing_context_has_pending_cross_document_traversal(child_handle);
        if has_ongoing_navigation {
            let window = script_context.global(scope);
            if let Some(owner) = unsafe { &*host_ptr }
                .current_window_execution_context_owner(OwnerDispatchScope::Child(child_handle))
                && let Some(binding) = unsafe { &*host_ptr }.clone_window_execution_context_binding(
                    scope,
                    owner,
                    OwnerDispatchScope::Child(child_handle),
                )
            {
                crate::context_bootstrap::stop_navigation_for_window_and_descendants(
                    scope, window, binding,
                );
            }
            if unsafe { &*host_ptr }.child_browsing_context_document_handle(child_handle)
                != Some(document_handle)
            {
                return None;
            }
            if let Some(owner) =
                unsafe { &*host_ptr }.current_child_document_task_owner(child_handle)
            {
                unsafe { &mut *host_ptr }.abort_window_requests_for_document(
                    crate::native_bridge::WindowDocumentOwner::Frame(owner),
                );
            }
        }
        let document_url = unsafe { &*host_ptr }.document_url_for_handle(document_handle);
        let document_base_url = unsafe { &*host_ptr }.document_base_url_for_handle(document_handle);
        // Validate the target owner before dispatching descendant lifecycle events.
        // Their handlers can run arbitrary script, including a
        // reentrant document.open(), so this admission snapshot must not be
        // committed after callbacks without being refreshed.
        unsafe { &mut *host_ptr }
            .frame_owner_store
            .plan_child_document_open_replacement(
                child_handle,
                document_handle,
                document_url,
                document_base_url,
            )?;

        Self::dispatch_document_open_descendant_frame_unload_lifecycle(
            scope,
            host_ptr,
            document_handle,
        );
        if unsafe { &*host_ptr }
            .child_browsing_contexts
            .get(&child_handle)
            .is_some_and(|entry| entry.pending_attribute_bootstrap_commit())
        {
            unsafe { &mut *host_ptr }
                .cancel_child_browsing_context_attribute_navigation(child_handle);
        }

        if unsafe { &*host_ptr }.child_browsing_context_document_handle(child_handle)
            != Some(document_handle)
            || unsafe { &*host_ptr }.child_document_active_parser_was_aborted(child_handle)
        {
            return None;
        }
        let previous_url = unsafe { &mut *host_ptr }.document_url_for_handle(document_handle);
        let replacement_url = entry_document
            .filter(|_| unsafe { &mut *host_ptr }.child_browsing_context_is_live(child_handle))
            .map(|entry| {
                unsafe { &mut *host_ptr }.document_open_replacement_url(document_handle, entry)
            });
        let document_url = replacement_url.as_ref().unwrap_or(&previous_url).clone();
        let document_base_url = if replacement_url.is_some() {
            if document_url == previous_url {
                unsafe { &mut *host_ptr }
                    .dom_host()
                    .node(document_handle)?
                    .as_document()?
                    .fallback_base_url()
                    .clone()
            } else {
                document_url.clone()
            }
        } else {
            unsafe { &mut *host_ptr }.document_base_url_for_handle(document_handle)
        };
        let replacement_plan = unsafe { &mut *host_ptr }
            .frame_owner_store
            .plan_child_document_open_replacement(
                child_handle,
                document_handle,
                document_url.clone(),
                document_base_url.clone(),
            )?;
        let retired_owner = replacement_plan.retired_owner();
        let resource_authority = unsafe { &*host_ptr }
            .document_resource_loader_for_owner(retired_owner)
            .expect("child document.open() requires its exact committed resource authority")
            .clone();
        let document_origin = unsafe { &*host_ptr }
            .child_browsing_context_window_origin(child_handle)
            .expect("child document.open() requires its committed Window origin");
        let children = unsafe { &*host_ptr }
            .dom_host()
            .child_handles(document_handle)
            .collect::<Vec<_>>();
        let current_owner =
            crate::custom_elements::with_custom_element_reaction_scope(scope, host_ptr, |scope| {
                let host = unsafe { &mut *host_ptr };
                let transition = host
                    .frame_owner_store
                    .commit_child_document_open_replacement(replacement_plan);
                let current_owner = transition
                    .current_owner()
                    .expect("committed child document-open replacement must install an owner");
                host.rebind_service_worker_document_after_open(
                    OwnerDispatchScope::Child(child_handle),
                    retired_owner,
                    current_owner,
                    document_url.clone(),
                );
                host.retire_embedded_document_fonts(document_handle);
                host.rebind_rendering_document_after_open(
                    document_handle,
                    retired_owner,
                    current_owner,
                    OwnerDispatchScope::Child(child_handle),
                );
                host.request_realtime_rendering_opportunity();
                host.replace_document_resource_loader_for_document_open(
                    crate::native_bridge::WindowDocumentOwner::Frame(retired_owner),
                    crate::network::context::DocumentFetchContext::new(
                        crate::native_bridge::WindowDocumentOwner::Frame(current_owner),
                        document_url.clone(),
                        document_base_url,
                        document_origin,
                    ),
                    crate::network::context::DocumentResourceAuthoritySource::Inherited(
                        resource_authority,
                    ),
                );

                host.clear_child_window_event_listeners(child_handle);
                host.clear_event_callbacks_for_document_replacement(document_handle, false);
                for child in children {
                    let _ = remove_child_to_current_reaction_queue(
                        scope,
                        host_ptr,
                        document_handle,
                        child,
                    );
                }

                if unsafe { &*host_ptr }.current_child_document_task_owner(child_handle)
                    != Some(current_owner)
                {
                    return None;
                }
                let host = unsafe { &mut *host_ptr };
                if replacement_url.is_some() {
                    host.set_dom_document_url_for_handle(document_handle, document_url.clone());
                }
                host.cancel_child_meta_refresh_navigation(child_handle);
                host.cancel_document_visual_subresource_fetches(retired_owner);
                host.retire_image_state_for_document(document_handle);
                host.cancel_pending_media_load_sequences_for_document(document_handle);
                host.cancel_pending_text_track_loads_for_document(document_handle);
                host.cancel_child_document_script_work_for_owner(child_handle, retired_owner);
                host.child_document_parsers
                    .clear(retired_owner.document_owner());
                Self::drop_child_browsing_context_subtree_with_window_realm(
                    scope,
                    host_ptr,
                    document_handle,
                );
                if unsafe { &*host_ptr }.current_child_document_task_owner(child_handle)
                    != Some(current_owner)
                {
                    return None;
                }
                let host = unsafe { &mut *host_ptr };
                if let Some(entry) = host.child_browsing_contexts.get_mut(&child_handle) {
                    // document.open() reuses this Document and its mutable origin.
                    entry.clear_script_execution_state();
                }
                host.reset_meta_content_security_policy_processing_for_document(document_handle);
                host.request_child_frame_realm_materialization(child_handle);
                host.install_empty_child_classic_script_runner_for_current_document(
                    child_handle,
                    current_owner.local_window_id,
                    current_owner.document_id,
                );
                host.dom_host_mut()
                    .mark_subtree_connected_preserving_owner_document(document_handle);
                let security_token_refreshed =
                    host.refresh_child_default_world_security_token(scope, child_handle);
                host.install_child_document_write_parser(
                    child_handle,
                    current_owner.document_owner(),
                    document_handle,
                    document_url.clone(),
                );
                host.note_child_frame_load_started_for_parent(child_handle);
                host.queue_child_frame_document_opened_event(child_handle);
                tracing::debug!(
                    ?child_handle,
                    ?retired_owner,
                    ?current_owner,
                    ?document_handle,
                    security_token_refreshed,
                    "opened child document stream through same-LocalWindow owner transaction"
                );
                Some(current_owner)
            })?;
        if unsafe { &*host_ptr }.current_child_document_task_owner(child_handle)
            != Some(current_owner)
        {
            return None;
        }
        if replacement_url.is_some() {
            let window = script_context.global(scope);
            crate::context_bootstrap::update_history_for_document_open(
                scope,
                window,
                &document_url,
            );
        }
        unsafe { &mut *host_ptr }
            .frame_owner_store
            .finish_child_document_open_replacement(child_handle, current_owner);
        (unsafe { &*host_ptr }.current_child_document_task_owner(child_handle)
            == Some(current_owner))
        .then_some(script_context)
    }

    /// Replaces a child frame's current document without invoking page-visible
    /// `Document.open`, `write`, or `close` properties.
    pub(crate) fn set_child_browsing_context_document_content(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        child_handle: DomHandle,
        html: &str,
    ) -> bool {
        let Some(document_handle) =
            unsafe { &*host_ptr }.child_browsing_context_document_handle(child_handle)
        else {
            return false;
        };
        let Some(script_context) = Self::begin_child_document_stream_replacement(
            scope,
            host_ptr,
            child_handle,
            document_handle,
            None,
        ) else {
            return false;
        };
        // Once the replacement stream is open, Page.setDocumentContent has
        // successfully handed the markup to this child Document. A `false`
        // pump result can mean that the parser is intentionally parked on a
        // parser-blocking stylesheet; it is not a missing-Document failure.
        let _ = unsafe { &mut *host_ptr }.pump_child_document_write_parser(
            scope,
            script_context,
            child_handle,
            document_handle,
            Some(html.to_owned()),
            true,
        );
        true
    }
}
