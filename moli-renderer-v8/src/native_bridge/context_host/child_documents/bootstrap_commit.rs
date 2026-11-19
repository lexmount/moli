use super::super::{
    ChildBrowsingContextBootstrap, ChildBrowsingContextSnapshot, PageScriptHost,
    child_frames::PendingChildFrameNavigation,
};
use super::{
    ChildDocumentCommitResult, ChildDocumentNavigationInitiator, LocalChildDocumentPreparation,
};
use crate::{
    context_bootstrap::PageSwapNavigation,
    document_runtime::DomHandle,
    frame_owner_model::{DocumentCreationKind, FrameDocumentNavigationLoadBinding},
};
use url::Url;

impl PageScriptHost {
    pub(in crate::native_bridge::context_host) fn commit_child_document_bootstrap_or_start_load(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        navigation_load: FrameDocumentNavigationLoadBinding,
        navigation: PendingChildFrameNavigation,
    ) -> Option<ChildDocumentCommitResult> {
        let PendingChildFrameNavigation {
            bootstrap,
            mut navigation_start,
            browser_navigation_kind,
            blob_resource,
            initiator,
            initiator_url,
            target_snapshot,
            source_policy,
            request_initiator,
        } = navigation;
        if !self.child_browsing_contexts.contains_key(&handle) {
            return None;
        }
        // An initial src can reach bootstrap without a Location command.
        let unhandled_url = matches!(&bootstrap, ChildBrowsingContextBootstrap::Url(url)
            if !self.child_navigation_url_is_handled(url));
        if unhandled_url
            || self
                .child_browsing_contexts
                .get(&handle)
                .and_then(|entry| entry.navigation_entry_seed().session_history.admitted_entry)
                .is_some_and(|entry| {
                    !self
                        .session_histories
                        .entry_is_current(super::super::OwnerDispatchScope::Child(handle), &entry)
                })
        {
            self.clear_child_browsing_context_pending_navigation(handle);
            if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
                entry.restore_navigation_entry_seed_from_committed();
            }
            let _ =
                self.finish_child_frame_navigation_without_load_dispatch(handle, navigation_load);
            return Some(ChildDocumentCommitResult::ready(None));
        }
        let mut creation_kind = child_document_creation_kind_for_bootstrap(&bootstrap);
        if let Some(request_url) = child_document_frame_csp_request_url(&bootstrap) {
            if let Some(violation) =
                self.frame_navigation_csp_report_only_violation(handle, request_url, initiator)
            {
                self.dispatch_frame_navigation_csp_violation_event_best_effort(
                    scope, handle, &violation,
                );
            }
            if let Some(violation) =
                self.frame_navigation_csp_violation(handle, request_url, initiator)
            {
                self.dispatch_frame_navigation_csp_violation_event_best_effort(
                    scope, handle, &violation,
                );
                crate::context_bootstrap::finish_joint_history_without_document_commit(
                    scope,
                    self,
                    super::super::OwnerDispatchScope::Child(handle),
                );
                self.cancel_child_document_navigation_before_load(handle, navigation_load);
                return Some(ChildDocumentCommitResult::ready(None));
            }
        }
        if self.child_document_navigation_would_recurse(handle, &bootstrap, initiator) {
            crate::context_bootstrap::finish_joint_history_without_document_commit(
                scope,
                self,
                super::super::OwnerDispatchScope::Child(handle),
            );
            self.cancel_child_document_navigation_before_load(handle, navigation_load);
            self.sync_existing_child_browsing_context_window_state(scope, handle);
            return Some(ChildDocumentCommitResult::ready(None));
        }
        if initiator != ChildDocumentNavigationInitiator::HistoryTraversal
            && !self.check_child_navigation_beforeunload_with_start(
                scope,
                handle,
                navigation_load,
                Some(&mut navigation_start),
            )
        {
            return Some(ChildDocumentCommitResult::ready(None));
        }
        self.cancel_child_meta_refresh_navigation(handle);
        let source_referrer_policy = request_initiator
            .as_ref()
            .map(crate::runtime::RendererNavigationInitiator::referrer_policy)
            .or_else(|| {
                source_policy
                    .as_ref()
                    .and_then(crate::runtime::RendererNavigationPolicy::referrer_policy)
            });
        let cached_snapshot = match self.materialize_local_child_snapshot_for_bootstrap(
            handle,
            &bootstrap,
            blob_resource.as_ref(),
        ) {
            LocalChildDocumentPreparation::Ready(snapshot) => {
                let mut snapshot = *snapshot;
                if let Some(policy) = &source_policy {
                    policy.apply_to(&mut snapshot.policy_container, &snapshot.url);
                }
                if matches!(&bootstrap, ChildBrowsingContextBootstrap::Srcdoc { .. }) {
                    let source_url = request_initiator
                        .as_ref()
                        .map(|source| source.url().clone())
                        .or_else(|| initiator_url.clone())
                        .or_else(|| {
                            self.owner_dispatch_scope_for_node(handle)
                                .and_then(|owner| {
                                    self.document_referrer_source_url_for_dispatch_scope(owner)
                                })
                        });
                    snapshot.policy_container.document_referrer = source_url
                        .and_then(|source| {
                            moli_fetch::referrer_value(
                                &source,
                                &snapshot.url,
                                Some(
                                    target_snapshot
                                        .referrer_policy(initiator, source_referrer_policy),
                                ),
                                None,
                            )
                        })
                        .unwrap_or_default();
                }
                snapshot = self.apply_page_csp_bypass_to_child_snapshot(snapshot);
                if !target_snapshot.apply_response_policy(
                    &mut snapshot.policy_container,
                    &snapshot.url,
                    &[],
                ) {
                    let policy = crate::document_runtime::DocumentPolicyContainer {
                        required_content_security_policy: snapshot
                            .policy_container
                            .required_content_security_policy,
                        ..Default::default()
                    };
                    snapshot = ChildBrowsingContextSnapshot::html(
                        snapshot.url,
                        "<!DOCTYPE html><html><head></head><body></body></html>".to_owned(),
                    )
                    .with_policy_container(policy);
                    creation_kind = DocumentCreationKind::Error;
                }
                Some(snapshot)
            }
            LocalChildDocumentPreparation::Historical(snapshot) => Some(*snapshot),
            LocalChildDocumentPreparation::ErrorDocument(snapshot) => {
                creation_kind = DocumentCreationKind::Error;
                Some(*snapshot)
            }
            LocalChildDocumentPreparation::Unavailable => None,
            LocalChildDocumentPreparation::IgnoredNavigation => {
                crate::context_bootstrap::finish_joint_history_without_document_commit(
                    scope,
                    self,
                    super::super::OwnerDispatchScope::Child(handle),
                );
                self.cancel_child_document_navigation_before_load(handle, navigation_load);
                self.sync_existing_child_browsing_context_window_state(scope, handle);
                return Some(ChildDocumentCommitResult::ready(None));
            }
        };
        let requires_async_load = cached_snapshot.is_none()
            && self.child_document_bootstrap_requires_async_load(&bootstrap);
        let owner_credentialless = self
            .child_browsing_contexts
            .get(&handle)
            .is_some_and(|entry| entry.owner_credentialless());
        let document_credentialless = self
            .child_browsing_context_document_credentialless_for_owner(handle, owner_credentialless);
        let credentialless_storage_nonce =
            self.child_document_credentialless_storage_nonce(document_credentialless);

        self.clear_pending_child_document_loads_for_handle(handle);

        if requires_async_load {
            if self
                .start_child_document_load(
                    handle,
                    navigation_load,
                    PendingChildFrameNavigation::new(
                        bootstrap.clone(),
                        initiator_url,
                        initiator,
                        target_snapshot,
                        blob_resource,
                    )
                    .with_navigation_start(navigation_start)
                    .with_browser_navigation_kind(browser_navigation_kind)
                    .with_source_policy(source_policy)
                    .with_request_initiator(request_initiator),
                )
                .is_some()
            {
                return Some(ChildDocumentCommitResult::pending());
            }
            let url = Self::child_browsing_context_bootstrap_url(&bootstrap)?;
            tracing::debug!(
                handle = ?handle,
                url = %url,
                "child document load could not start"
            );
            let snapshot = ChildBrowsingContextSnapshot::html(
                url,
                "<!DOCTYPE html><html><head></head><body></body></html>".to_owned(),
            );
            let window_commit_preflight =
                self.capture_child_document_window_commit_preflight(handle);
            self.dispatch_child_browsing_context_unload_lifecycle_if_needed(
                scope,
                handle,
                PageSwapNavigation::default(),
            );
            if !self
                .child_document_window_commit_preflight_is_current(handle, &window_commit_preflight)
            {
                let _ = self
                    .finish_child_frame_navigation_without_load_dispatch(handle, navigation_load);
                return Some(ChildDocumentCommitResult::ready(None));
            }
            let sandbox = self.child_browsing_context_sandbox_policy_from_owner(handle);
            let permissions_policy = self.child_browsing_context_permissions_policy_for_document(
                handle,
                &bootstrap,
                sandbox,
                &snapshot.policy_container.permissions_policy,
            );
            {
                let entry = self.child_browsing_contexts.get_mut(&handle)?;
                entry.set_document_permissions_policy(permissions_policy);
                entry.commit_child_document_after_failed_async_start(
                    bootstrap,
                    &snapshot,
                    sandbox,
                    document_credentialless,
                    credentialless_storage_nonce,
                );
                entry.set_performance_navigation_start(navigation_start);
            }
            let snapshot =
                self.cache_child_snapshot_with_current_document_policy(handle, snapshot)?;
            let loader_id = self.allocate_child_document_loader_id();
            let window_commit = self.plan_child_document_window_commit(
                handle,
                &snapshot,
                window_commit_preflight,
                creation_kind,
                Some(loader_id),
            );
            let install = self.install_child_browsing_context_current_document_from_snapshot(
                scope,
                handle,
                &snapshot,
                window_commit,
                false,
                None,
            )?;
            self.complete_pending_service_worker_child_client_navigation(handle);
            return Some(ChildDocumentCommitResult::from_install(install));
        }

        let sandbox = self.child_browsing_context_sandbox_policy_from_owner(handle);
        let window_commit_preflight = self.capture_child_document_window_commit_preflight(handle);
        let page_swap =
            cached_snapshot
                .as_ref()
                .map_or_else(PageSwapNavigation::default, |snapshot| {
                    let target_sandbox = sandbox
                        .with_response_content_security_policy(snapshot.policy_container.sandbox);
                    self.page_swap_navigation_for_child(
                        handle,
                        &snapshot.url,
                        creation_kind != DocumentCreationKind::Error
                            && !target_sandbox.forces_opaque_origin,
                    )
                });
        self.dispatch_child_browsing_context_unload_lifecycle_if_needed(scope, handle, page_swap);
        if !self.child_document_window_commit_preflight_is_current(handle, &window_commit_preflight)
        {
            let _ =
                self.finish_child_frame_navigation_without_load_dispatch(handle, navigation_load);
            return Some(ChildDocumentCommitResult::ready(None));
        }
        let permissions_policy = self.child_browsing_context_permissions_policy_for_document(
            handle,
            &bootstrap,
            sandbox,
            &cached_snapshot
                .as_ref()
                .map(|snapshot| snapshot.policy_container.permissions_policy.clone())
                .unwrap_or_default(),
        );
        {
            let entry = self.child_browsing_contexts.get_mut(&handle)?;
            entry.set_document_permissions_policy(permissions_policy);
            entry.commit_new_child_document(
                bootstrap,
                cached_snapshot.as_ref(),
                sandbox,
                document_credentialless,
                credentialless_storage_nonce,
            );
            entry.set_performance_navigation_start(navigation_start);
        }

        let result = if let Some(snapshot) = cached_snapshot {
            let snapshot =
                self.cache_child_snapshot_with_current_document_policy(handle, snapshot)?;
            let loader_id = self.allocate_child_document_loader_id();
            let window_commit = self.plan_child_document_window_commit(
                handle,
                &snapshot,
                window_commit_preflight,
                creation_kind,
                Some(loader_id),
            );
            let install = self.install_child_browsing_context_current_document_from_snapshot(
                scope,
                handle,
                &snapshot,
                window_commit,
                false,
                None,
            )?;
            ChildDocumentCommitResult::from_install(install)
        } else {
            self.disconnect_shared_worker_clients_for_child_context(handle);
            self.clear_child_window_event_listeners(handle);
            self.replace_child_custom_elements_registry_for_document_commit(scope, handle);
            self.clear_child_browsing_context_current_document(handle);
            self.register_or_update_service_worker_child_client(handle);
            ChildDocumentCommitResult::ready(None)
        };
        self.complete_pending_service_worker_child_client_navigation(handle);
        Some(result)
    }

    pub(in crate::native_bridge::context_host) fn cache_child_snapshot_with_current_document_policy(
        &mut self,
        handle: DomHandle,
        mut snapshot: ChildBrowsingContextSnapshot,
    ) -> Option<ChildBrowsingContextSnapshot> {
        let entry = self.child_browsing_contexts.get_mut(&handle)?;
        snapshot.policy_container = entry.document_policy_container_snapshot();
        entry.cache_snapshot(snapshot.clone());
        Some(snapshot)
    }

    fn cancel_child_document_navigation_before_load(
        &mut self,
        handle: DomHandle,
        navigation_load: FrameDocumentNavigationLoadBinding,
    ) {
        let _ = self.finish_child_frame_navigation_without_load_dispatch(handle, navigation_load);
        self.clear_pending_child_document_loads_for_handle(handle);
        self.reject_replaced_service_worker_child_client_navigation(
            handle,
            "Cannot navigate to URL.".to_owned(),
        );
        self.clear_child_browsing_context_pending_navigation(handle);
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.clear_pending_document_load();

            entry.restore_navigation_entry_seed_from_committed();
        }
    }
}

fn child_document_creation_kind_for_bootstrap(
    bootstrap: &ChildBrowsingContextBootstrap,
) -> DocumentCreationKind {
    match bootstrap {
        ChildBrowsingContextBootstrap::Srcdoc { .. } => DocumentCreationKind::Srcdoc,
        ChildBrowsingContextBootstrap::AboutBlank
        | ChildBrowsingContextBootstrap::Url(_)
        | ChildBrowsingContextBootstrap::Request(_) => DocumentCreationKind::Navigation,
    }
}

fn child_document_frame_csp_request_url(bootstrap: &ChildBrowsingContextBootstrap) -> Option<&Url> {
    let url = match bootstrap {
        ChildBrowsingContextBootstrap::Url(url) => url,
        ChildBrowsingContextBootstrap::Request(request) => &request.url,
        ChildBrowsingContextBootstrap::AboutBlank
        | ChildBrowsingContextBootstrap::Srcdoc { .. } => {
            return None;
        }
    };
    if moli_url::is_about_blank(url) || url.scheme() == "javascript" {
        return None;
    }
    Some(url)
}
