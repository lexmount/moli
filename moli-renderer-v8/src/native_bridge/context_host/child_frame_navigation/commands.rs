use super::super::{
    ChildBrowsingContextBootstrap, ChildBrowsingContextNavigationRequest,
    NavigationHistoryEntrySeed, PageScriptHost, child_documents::ChildDocumentNavigationInitiator,
    child_frames::PendingChildFrameNavigation,
};
use crate::document_runtime::DomHandle;
use url::Url;

impl PageScriptHost {
    fn child_navigation_target_url(&self, handle: DomHandle, resolved_url: &str) -> Option<Url> {
        self.child_browsing_contexts.get(&handle)?;
        let url = Url::parse(resolved_url).ok()?;
        // Queuing a replacement aborts the active parser and updates pending
        // history. A URL we cannot load must leave both untouched.
        self.child_navigation_url_is_handled(&url).then_some(url)
    }

    pub(crate) fn queue_deferred_child_form_navigation_request(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        request: ChildBrowsingContextNavigationRequest,
        entry_seed: Option<NavigationHistoryEntrySeed>,
        mutation: NavigationHistoryMutation,
        initiator: Option<super::super::OwnerDispatchScope>,
    ) -> bool {
        let Some(entry) = self.child_browsing_contexts.get(&handle) else {
            return false;
        };
        if request.url.scheme() == "javascript" {
            return self.queue_child_browsing_context_navigation_without_seed_update(
                scope,
                handle,
                request.url.as_str(),
                None,
                initiator,
            );
        }
        let entry_seed = entry_seed.unwrap_or_else(|| {
            // A named target need not have a Window wrapper yet. Use its
            // committed history, never a previously planned form navigation.
            let committed = entry.committed_navigation_entry_seed();
            let index = committed
                .entries
                .iter()
                .find(|entry| entry.history_index == committed.current_index)
                .map_or(0, |entry| entry.index);
            cross_document_navigation_seed(
                committed.entries,
                committed.current_index,
                index,
                &request.url,
                mutation,
                moli_page_types::NavigationSourceDocument::from_initial_empty(
                    self.child_current_document_is_initial_empty(handle),
                ),
            )
        });
        if request.method == "GET" {
            let request_initiator =
                initiator.and_then(|source| self.navigation_initiator_for_owner(source));
            return self.queue_deferred_child_browsing_context_navigation_from_entry_seed(
                scope,
                handle,
                request.url.as_str(),
                entry_seed,
                moli_fetch::BrowserNavigationRequestKind::Navigate,
                None,
                request_initiator,
                initiator,
            );
        }
        self.reject_replaced_service_worker_child_client_navigation(
            handle,
            "The navigation was canceled.".to_owned(),
        );
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.replace_navigation_entry_seed(entry_seed);
        }
        let url = request.url.clone();
        let blob_resource = self.capture_child_blob_resource(&url, initiator);
        if self
            .set_child_browsing_context_pending_navigation(
                handle,
                PendingChildFrameNavigation::new(
                    ChildBrowsingContextBootstrap::Request(request),
                    None,
                    ChildDocumentNavigationInitiator::BrowsingContext(None),
                    self.snapshot_child_navigation_target(handle, &url),
                    blob_resource,
                ),
                false,
                initiator,
            )
            .is_none()
        {
            return false;
        }
        let download_policy = self.capture_child_navigation_download_policy(scope, handle);
        self.register_reserved_service_worker_child_client_for_navigation(handle, &url);
        let queued = self.queue_child_browsing_context_navigation_commit(handle);
        self.remember_child_navigation_download_policy(handle, download_policy, queued)
    }

    pub(crate) fn navigate_child_browsing_context_to_url(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        resolved_url: &str,
    ) -> bool {
        self.navigate_child_browsing_context_to_url_with_initiator(
            scope,
            handle,
            resolved_url,
            false,
        )
    }

    pub(crate) fn navigate_child_browsing_context_from_browser(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        resolved_url: &str,
    ) -> bool {
        self.navigate_child_browsing_context_to_url_with_initiator(
            scope,
            handle,
            resolved_url,
            true,
        )
    }

    fn navigate_child_browsing_context_to_url_with_initiator(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        resolved_url: &str,
        browser_initiated: bool,
    ) -> bool {
        let download_policy = self.capture_child_navigation_download_policy(scope, handle);
        let Some(url) = self.child_navigation_target_url(handle, resolved_url) else {
            return false;
        };
        if url.scheme() == "file" {
            let dispatch_scope = self.entered_owner_dispatch_scope(scope);
            let Some(source) = self.document_resource_loader_for_dispatch_scope(dispatch_scope)
            else {
                return false;
            };
            let client = source.request_client();
            let allows_local_files = !client.local_file_policy().blocks_host_file_access()
                && (browser_initiated || client.has_document_file_access());
            if !allows_local_files {
                return false;
            }
            let context = source.fetch_context();
            let request = ChildBrowsingContextNavigationRequest {
                initiator: crate::runtime::RendererNavigationInitiator::new(
                    context.document_url().clone(),
                    context.request_origin(),
                    None,
                    self.document_policy_container_for_inheritance(dispatch_scope)
                        .unwrap_or_default(),
                    allows_local_files,
                ),
                url,
                method: "GET".to_owned(),
                body: None,
                request_headers: Vec::new(),
            };
            return self.navigate_child_browsing_context_with_request(scope, handle, request);
        }
        self.reject_replaced_service_worker_child_client_navigation(
            handle,
            "The navigation was canceled.".to_owned(),
        );
        let replace_initial_empty_document = self.child_current_document_is_initial_empty(handle);
        let source = moli_page_types::NavigationSourceDocument::from_initial_empty(
            replace_initial_empty_document,
        );
        if url.scheme() != "javascript"
            && let Some(entry) = self.child_browsing_contexts.get_mut(&handle)
        {
            if replace_initial_empty_document {
                entry.replace_navigation_in_entry_seed(&url, source);
            } else {
                entry.apply_navigation_to_entry_seed(&url, source);
            }
        }
        self.sync_existing_child_browsing_context_window_state(scope, handle);
        let context = scope
            .get_incumbent_context()
            .unwrap_or_else(|| scope.get_current_context());
        let initiator = self.window_dispatch_scope_for_context(scope, context);
        let queued = self.queue_child_browsing_context_navigation_to_url(handle, &url, None, initiator);
        self.remember_child_navigation_download_policy(handle, download_policy, queued)
    }

    pub(crate) fn queue_child_browsing_context_navigation_from_existing_seed(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        resolved_url: &str,
        replace_current: bool,
        initiator: Option<super::super::OwnerDispatchScope>,
    ) -> bool {
        let download_policy = self.capture_child_navigation_download_policy(scope, handle);
        let queued = self.queue_child_browsing_context_navigation_from_existing_seed_with_initiator(
            handle,
            resolved_url,
            replace_current,
            initiator,
            ChildDocumentNavigationInitiator::BrowsingContext(None),
            Default::default(),
        );
        self.remember_child_navigation_download_policy(handle, download_policy, queued)
    }

    pub(crate) fn queue_child_browsing_context_attribute_navigation_from_existing_seed(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        resolved_url: &str,
        replace_current: bool,
        initiator: Option<super::super::OwnerDispatchScope>,
    ) -> bool {
        let document_url = self
            .dom_host()
            .owner_document_handle(handle)
            .map(|document| self.document_url_for_handle(document));
        let resource_initiator = crate::context_bootstrap::ResourceTimingInitiator::capture_window(
            scope,
            self,
            document_url.as_ref(),
        );
        self.queue_child_browsing_context_navigation_from_existing_seed_with_initiator(
            handle,
            resolved_url,
            replace_current,
            initiator,
            ChildDocumentNavigationInitiator::FrameOwnerElement,
            resource_initiator,
        )
    }

    fn queue_child_browsing_context_navigation_from_existing_seed_with_initiator(
        &mut self,
        handle: DomHandle,
        resolved_url: &str,
        replace_current: bool,
        initiator: Option<super::super::OwnerDispatchScope>,
        navigation_initiator: ChildDocumentNavigationInitiator,
        resource_initiator: crate::context_bootstrap::ResourceTimingInitiator,
    ) -> bool {
        let Some(url) = self.child_navigation_target_url(handle, resolved_url) else {
            return false;
        };
        self.reject_replaced_service_worker_child_client_navigation(
            handle,
            "The navigation was canceled.".to_owned(),
        );
        let source = moli_page_types::NavigationSourceDocument::from_initial_empty(
            self.child_current_document_is_initial_empty(handle),
        );
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.apply_queued_navigation_to_entry_seed(&url, replace_current, source);
        }
        self.queue_child_browsing_context_navigation_to_url_with_initiator(
            handle,
            &url,
            None,
            initiator,
            navigation_initiator,
            resource_initiator,
        )
    }

    pub(crate) fn queue_child_browsing_context_navigation_without_seed_update(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        resolved_url: &str,
        initiator_url: Option<Url>,
        initiator: Option<super::super::OwnerDispatchScope>,
    ) -> bool {
        let download_policy = self.capture_child_navigation_download_policy(scope, handle);
        let Some(url) = self.child_navigation_target_url(handle, resolved_url) else {
            return false;
        };
        let queued = self.queue_child_browsing_context_navigation_to_url(handle, &url, initiator_url, initiator);
        self.remember_child_navigation_download_policy(handle, download_policy, queued)
    }

    pub(crate) fn queue_child_file_navigation_without_seed_update(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        url: Url,
        initiator: crate::runtime::RendererNavigationInitiator,
    ) -> bool {
        let download_policy = self.capture_child_navigation_download_policy(scope, handle);
        let request = ChildBrowsingContextNavigationRequest {
            url,
            method: "GET".to_owned(),
            body: None,
            request_headers: Vec::new(),
            initiator,
        };
        let queued = self.queue_child_browsing_context_navigation_request(handle, request);
        self.remember_child_navigation_download_policy(handle, download_policy, queued)
    }

    pub(crate) fn queue_deferred_child_browsing_context_navigation_from_entry_seed(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        resolved_url: &str,
        entry_seed: NavigationHistoryEntrySeed,
        browser_navigation_kind: moli_fetch::BrowserNavigationRequestKind,
        initiator_url: Option<Url>,
        request_initiator: Option<crate::runtime::RendererNavigationInitiator>,
        initiator: Option<super::super::OwnerDispatchScope>,
    ) -> bool {
        let download_policy = self.capture_child_navigation_download_policy(scope, handle);
        let Some(url) = self.child_navigation_target_url(handle, resolved_url) else {
            return false;
        };
        let bootstrap = self
            .child_browsing_contexts
            .get(&handle)
            .and_then(|entry| entry.local_history_bootstrap(&entry_seed))
            .unwrap_or_else(|| ChildBrowsingContextBootstrap::Url(url.clone()));
        let blob_resource = self.capture_child_blob_resource(&url, initiator);
        let source_policy = request_initiator
            .as_ref()
            .and_then(|source| source.document_policy(&url));
        self.reject_replaced_service_worker_child_client_navigation(
            handle,
            "The navigation was canceled.".to_owned(),
        );
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.replace_navigation_entry_seed(entry_seed);
        }
        if self
            .set_child_browsing_context_pending_navigation(
                handle,
                PendingChildFrameNavigation::new(
                    bootstrap,
                    initiator_url,
                    ChildDocumentNavigationInitiator::BrowsingContext(None),
                    self.snapshot_child_navigation_target(handle, &url),
                    blob_resource,
                )
                .with_browser_navigation_kind(browser_navigation_kind)
                .with_source_policy(source_policy)
                .with_request_initiator(request_initiator),
                false,
                None,
            )
            .is_none()
        {
            return false;
        }
        self.register_reserved_service_worker_child_client_for_navigation(handle, &url);
        let queued = self.queue_child_browsing_context_navigation_commit(handle);
        self.remember_child_navigation_download_policy(handle, download_policy, queued)
    }

    pub(crate) fn cancel_joint_child_history_navigation(
        &mut self,
        handle: DomHandle,
        step: moli_session_history::SessionHistoryStepId,
    ) {
        if self
            .child_browsing_contexts
            .get(&handle)
            .is_some_and(|entry| {
                entry.navigation_entry_seed().session_history.target_step == Some(step)
            })
        {
            self.clear_child_browsing_context_pending_navigation(handle);
            if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
                entry.restore_navigation_entry_seed_from_committed();
            }
        }
    }

    pub(crate) fn queue_deferred_child_browsing_context_navigation_to_url(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        resolved_url: &str,
    ) -> bool {
        let download_policy = self.capture_child_navigation_download_policy(scope, handle);
        let Some(url) = self.child_navigation_target_url(handle, resolved_url) else {
            return false;
        };
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.apply_deferred_navigation_to_entry_seed(&url);
        }
        if self
            .set_child_browsing_context_pending_navigation(
                handle,
                ChildBrowsingContextBootstrap::Url(url),
                None,
                false,
            )
            .is_none()
        {
            return false;
        }
        let queued = self.queue_child_browsing_context_navigation_commit(handle);
        self.remember_child_navigation_download_policy(handle, download_policy, queued)
    }

    pub(crate) fn queue_deferred_child_browsing_context_navigation_request(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        request: ChildBrowsingContextNavigationRequest,
    ) -> bool {
        let download_policy = self.capture_child_navigation_download_policy(scope, handle);
        if !self.child_browsing_contexts.contains_key(&handle) {
            return false;
        }
        self.reject_replaced_service_worker_child_client_navigation(
            handle,
            "The navigation was canceled.".to_owned(),
        );
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.apply_deferred_navigation_to_entry_seed(&request.url);
        }
        if self
            .set_child_browsing_context_pending_navigation(
                handle,
                ChildBrowsingContextBootstrap::Request(request),
                None,
                false,
            )
            .is_none()
        {
            return false;
        }
        let queued = self.queue_child_browsing_context_navigation_commit(handle);
        self.remember_child_navigation_download_policy(handle, download_policy, queued)
    }

    pub(crate) fn child_browsing_context_has_pending_cross_document_traversal(
        &self,
        handle: DomHandle,
    ) -> bool {
        let Some(entry) = self.child_browsing_contexts.get(&handle) else {
            return false;
        };
        if !entry.has_pending_navigation_or_document_load() {
            return false;
        }
        let pending = entry.navigation_entry_seed();
        // The pending activation describes the destination, not the active
        // Document's last navigation. A traversal must also change position.
        pending.current_index != entry.committed_navigation_entry_seed().current_index
            && pending
                .activation
                .as_ref()
                .and_then(|activation| activation.navigation_type.as_deref())
                == Some("traverse")
    }

    pub(crate) fn cancel_pending_child_browsing_context_navigation(&mut self, handle: DomHandle) {
        let Some(entry) = self.child_browsing_contexts.get_mut(&handle) else {
            return;
        };
        if !entry.has_pending_navigation_or_document_load() {
            return;
        }
        entry.clear_pending_navigation();
        entry.restore_navigation_entry_seed_from_committed();
        self.retire_current_child_navigation_commit_task(handle);
        self.clear_pending_form_submission_child_target(handle);
        self.reject_replaced_service_worker_child_client_navigation(
            handle,
            "The navigation was canceled.".to_owned(),
        );
        if let Some(navigation_load) = self.current_child_navigation_load(handle) {
            let _ =
                self.finish_child_frame_navigation_without_load_dispatch(handle, navigation_load);
        }
        // Removing the request's owner also makes an already-arriving network
        // completion stale; it must never install a Document after cancellation.
        self.clear_pending_child_document_loads_for_handle(handle);
    }
}
