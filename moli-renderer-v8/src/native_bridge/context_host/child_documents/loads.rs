use super::super::{
    ChildBrowsingContextBootstrap, OwnerDispatchScope, PageScriptHost,
    child_frames::{ChildNavigationTargetSnapshot, PendingChildFrameNavigation},
};
use super::{
    ChildDocumentNavigationInitiator, PendingChildDocumentNavigation,
    configure_child_document_navigation_request,
    frame_owner_resource_timing::PendingFrameOwnerResourceTiming,
    snapshots::child_document_content_type_from_headers,
};
#[cfg(test)]
use crate::referrer_policy::response_referrer_policy_from_headers;
#[cfg(any(test, feature = "devtools"))]
use crate::types::PendingSubresourceContinueEvent;
#[cfg(test)]
use crate::types::SubresourceInterceptionClasses;
use crate::{
    content_security_policy::{
        ContentSecurityPolicyViolationEventFields, send_content_security_policy_reports,
    },
    context_bootstrap::{PageSwapNavigation, construct_original_event},
    document_runtime::{
        DocumentNavigationEmbeddingContext, DocumentPolicyContainer, DomHandle, EventTargetHandle,
    },
    document_script_scheduler::FrameDocumentClassicScriptSchedulerWork,
    frame_owner_model::{
        ChildDocumentNavigationFetchTarget, DocumentCreationKind,
        FrameDocumentInteractiveLifecycleAction, FrameRequestKind,
    },
    navigation_document::{decode_navigation_document_response, navigation_response_content_type},
    service_worker_runtime::ServiceWorkerClientFrameType,
    types::{
        ChildDocumentDownload, ChildDocumentLoadCompletion, ChildDocumentLoadNetworkAttribution,
        ChildDocumentLoadOutcome, LoadedChildDocument, PendingSubresourceFetchInfo,
        SubresourceResourceType, SubresourceResponseBody,
    },
};

pub(crate) struct AppliedChildDocumentLoadCompletion {
    /// Initial parser-classic work produced by the committed child document.
    /// The ScriptVm owner queues this directly into the document-script
    /// scheduler; it should not round-trip through the host ready-input bridge.
    initial_classic_ready_work: Option<FrameDocumentClassicScriptSchedulerWork>,
    parser_stop_action: Option<FrameDocumentInteractiveLifecycleAction>,
    owner_transition: Option<crate::frame_owner_model::FrameDocumentOwnerTransition>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ChildDocumentLoadBodyActivity {
    NoPageCodeOrEventDispatch,
    PageCodeOrEventDispatch,
}

pub(crate) enum ChildDocumentLoadApplication {
    Applied {
        followup: Option<Box<AppliedChildDocumentLoadCompletion>>,
        body_activity: ChildDocumentLoadBodyActivity,
    },
    /// The terminal was authorized before entering JS, but a lifecycle handler
    /// replaced its navigation target. The returned terminal may still carry a
    /// historical Network fact, but must not commit or clean up the replacement.
    SupersededDuringApplication {
        completion: Box<ChildDocumentLoadCompletion>,
        body_activity: ChildDocumentLoadBodyActivity,
    },
}

impl AppliedChildDocumentLoadCompletion {
    fn new(
        initial_classic_ready_work: Option<FrameDocumentClassicScriptSchedulerWork>,
        parser_stop_action: Option<FrameDocumentInteractiveLifecycleAction>,
        owner_transition: Option<crate::frame_owner_model::FrameDocumentOwnerTransition>,
    ) -> Self {
        Self {
            initial_classic_ready_work,
            parser_stop_action,
            owner_transition,
        }
    }

    pub(crate) fn into_followups(
        self,
    ) -> (
        Option<FrameDocumentClassicScriptSchedulerWork>,
        Option<FrameDocumentInteractiveLifecycleAction>,
        Option<crate::frame_owner_model::FrameDocumentOwnerTransition>,
    ) {
        (
            self.initial_classic_ready_work,
            self.parser_stop_action,
            self.owner_transition,
        )
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge::context_host) fn clear_pending_child_document_loads_for_handle(
        &mut self,
        handle: DomHandle,
    ) {
        let pending_ids = self
            .pending_child_document_navigations
            .iter()
            .filter_map(|(load_id, pending)| {
                (pending.target.child_handle() == handle).then_some(*load_id)
            })
            .collect::<Vec<_>>();
        for load_id in pending_ids {
            if let Some(pending) = self.pending_child_document_navigations.remove(&load_id) {
                pending.resource_loader.cancel();
                if let Some(internal_id) = pending.paused_fetch {
                    self.abort_subresource_fetch(internal_id);
                }
                self.finish_pending_child_document_navigation_owner_request(&pending);
                let _ = self.settle_child_navigation_load(
                    handle,
                    pending.target.navigation_load(),
                    false,
                );
            }
        }
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.clear_pending_document_load();
        }
    }

    pub(in crate::native_bridge::context_host::child_documents) fn start_child_document_load(
        &mut self,
        handle: DomHandle,
        navigation_load: crate::frame_owner_model::FrameDocumentNavigationLoadBinding,
        navigation: PendingChildFrameNavigation,
    ) -> Option<u64> {
        let PendingChildFrameNavigation {
            bootstrap,
            navigation_start,
            browser_navigation_kind,
            blob_resource,
            initiator,
            initiator_url,
            target_snapshot,
            source_policy,
            request_initiator,
        } = navigation;
        let target_url = Self::child_browsing_context_bootstrap_url(&bootstrap)?;
        let initiating_owner = navigation_load.owner();
        let initiating_loader = self.document_resource_loader_for_owner(initiating_owner)?;
        let resource_loader =
            crate::network::navigation::NavigationResourceLoader::new_for_child_document(
                initiating_loader.request_client().clone(),
                target_url.clone(),
                initiating_loader.task_runner(),
                navigation_start,
            );
        let frame_id = self
            .child_browsing_contexts
            .get(&handle)?
            .frame_id()
            .to_owned();
        let parent_frame_id = self.child_browsing_context_parent_frame_id(handle);
        let completion_tx = self.resource_completion_tx.clone();
        let load_id = self.next_child_document_load_id;
        self.next_child_document_load_id = self.next_child_document_load_id.wrapping_add(1);
        let (owner_document_id, owner_request_id) = self
            .frame_owner_store
            .begin_child_document_request(handle)?;
        if owner_document_id != navigation_load.owner().document_id {
            let _ = self
                .frame_owner_store
                .finish_document_request(owner_document_id, owner_request_id);
            tracing::warn!(
                ?handle,
                ?navigation_load,
                ?owner_document_id,
                "refusing child document fetch whose request owner differs from its navigation binding"
            );
            return None;
        }
        let target = ChildDocumentNavigationFetchTarget::new(
            handle,
            load_id,
            navigation_load,
            owner_request_id,
        );
        let loader_id = self.allocate_child_document_loader_id();
        let network_attribution =
            ChildDocumentLoadNetworkAttribution::new(frame_id, parent_frame_id, loader_id);
        self.note_child_frame_load_started_for_parent(handle);
        let owner_credentialless = self
            .child_browsing_contexts
            .get(&handle)
            .is_some_and(|entry| entry.owner_credentialless());
        let document_credentialless = self
            .child_browsing_context_document_credentialless_for_owner(handle, owner_credentialless);
        let credentialless_storage_nonce =
            self.child_document_credentialless_storage_nonce(document_credentialless);
        let network_partition_key = self.child_browsing_context_navigation_network_partition_key(
            handle,
            &bootstrap,
            credentialless_storage_nonce,
        );
        let browser_context_runtime = self.browser_context_runtime();
        let frame_owner_resource_timing = self.pending_frame_owner_resource_timing(
            handle,
            &target_url,
            initiator,
            target_snapshot.resource_timing_initiator().clone(),
        );
        let timing_origin = frame_owner_resource_timing.as_ref().map_or_else(
            || initiating_loader.fetch_context().request_origin(),
            PendingFrameOwnerResourceTiming::request_origin,
        );
        let initiator_url =
            initiator_url.unwrap_or_else(|| self.document_url_for_child_context(handle));
        let browser_context = self.cookie_browser_context();
        self.pending_child_document_navigations.insert(
            load_id,
            PendingChildDocumentNavigation {
                admitted_history_entry: self
                    .child_browsing_contexts
                    .get(&handle)
                    .and_then(|entry| entry.navigation_entry_seed().session_history.admitted_entry),
                target,
                target_url: target_url.clone(),
                resource_loader: resource_loader.clone(),
                document_credentialless,
                credentialless_storage_nonce,
                initiator,
                frame_owner_resource_timing,
                paused_fetch: None,
            },
        );
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.mark_pending_document_load(load_id);
        }
        let download_policy = match initiator {
            ChildDocumentNavigationInitiator::BrowsingContext(Some(policy)) => policy,
            _ => ChildNavigationDownloadPolicy {
                source_allows: match initiator {
                    ChildDocumentNavigationInitiator::FrameOwnerElement => {
                        self.document_allows_downloads_for_handle(handle)
                    }
                    ChildDocumentNavigationInitiator::BrowsingContext(_)
                    | ChildDocumentNavigationInitiator::HistoryTraversal => {
                        self.owner_allows_downloads(OwnerDispatchScope::Child(handle))
                    }
                },
                target_allows: self
                    .child_browsing_context_sandbox_policy_from_owner(handle)
                    .allows_downloads,
                bypass_response_csp: self.bypass_content_security_policy(),
            },
        };
        let fetch =
            ChildDocumentFetch {
                response_body: None,
                initial_request: None,
                download_policy,
                blob_resource,
                target_snapshot: target_snapshot.clone(),
                timing_origin,
                target,
                network_attribution,
                network_info: None,
                redirect: None,
                request: child_document_load_request(bootstrap)
                    .map(|request| {
                        let parent = self.parent_document_resource_loader_for_child_context(handle);
                        let file_from_frame_owner = target_url.scheme() == "file"
                            && initiator == ChildDocumentNavigationInitiator::FrameOwnerElement
                            && parent.as_ref().is_some_and(|loader| {
                                loader.request_client().has_document_file_access()
                            });
                        let request = if file_from_frame_owner {
                            request.with_local_file_navigation_access(
                                moli_fetch::LocalFileNavigationAccess::BrowserGranted,
                            )
                        } else {
                            request
                        };
                        target_snapshot
                        .configure_request(
                            configure_child_document_navigation_request(
                                request,
                                &initiator_url,
                                parent.as_ref(),
                                request_initiator.as_ref(),
                                &browser_context,
                            ),
                            initiator,
                            request_initiator.as_ref()
                                .map(crate::runtime::RendererNavigationInitiator::referrer_policy)
                                .or_else(|| source_policy.as_ref().and_then(
                                    crate::runtime::RendererNavigationPolicy::referrer_policy,
                                )),
                        )
                        .with_browser_navigation_kind(browser_navigation_kind)
                        .with_page_network_policy()
                        .with_network_partition_key(network_partition_key)
                    })
                    .map(|request| {
                        crate::network::navigation::NavigationInterception::new(
                            resource_loader.clone(),
                            request,
                        )
                    }),
                reserved_service_worker_client: None,
                browser_context_runtime,
                resource_loader,
                completion_tx,
                encoding_context: self.child_document_encoding_context(handle),
                source_policy,
            };
        let paused_fetch =
            self.start_child_document_fetch(handle, initiating_owner, &initiating_loader, fetch);
        if let Some(pending) = self.pending_child_document_navigations.get_mut(&load_id) {
            pending.paused_fetch = paused_fetch;
        }
        Some(load_id)
    }

    pub(crate) fn has_pending_child_document_loads(&self) -> bool {
        !self.pending_child_document_navigations.is_empty()
    }

    pub(crate) fn has_pending_child_document_lifecycle(&self) -> bool {
        self.has_pending_child_document_loads()
            // Reserving a navigation commit ends resource preparation, but
            // the current Document is not replaced until the frame-lane task
            // runs. Lifecycle observers must keep waiting across that gap.
            || self.has_pending_child_navigation_commit_task()
            || self
                .frame_owner_store
                .has_pending_current_child_document_lifecycle()
    }

    pub(in crate::native_bridge::context_host) fn child_document_load_is_pending(
        &self,
        handle: DomHandle,
    ) -> bool {
        self.child_browsing_contexts
            .get(&handle)
            .and_then(|entry| entry.pending_document_load_id())
            .is_some_and(|load_id| {
                self.pending_child_document_navigations
                    .contains_key(&load_id)
            })
    }

    pub(crate) fn current_child_document_navigation_fetch_target(
        &self,
        handle: DomHandle,
    ) -> Option<ChildDocumentNavigationFetchTarget> {
        if !self.child_browsing_context_host_is_active(handle) {
            return None;
        }
        let entry = self.child_browsing_contexts.get(&handle)?;
        let load_id = entry.pending_document_load_id()?;
        if !entry.pending_document_navigation_owner_is_current(load_id) {
            return None;
        }
        let pending = self.pending_child_document_navigations.get(&load_id)?;
        let target = pending.target;
        if target.child_handle() != handle
            || self.current_child_navigation_load(handle) != Some(target.navigation_load())
            || !self.frame_owner_store.document_request_is_current(
                target.task_owner().document_id,
                target.request_id(),
                FrameRequestKind::DocumentNavigation,
            )
        {
            return None;
        }
        Some(target)
    }

    pub(crate) fn record_historical_child_document_load_network(
        &mut self,
        completion: &ChildDocumentLoadCompletion,
    ) -> bool {
        if let Some(failure) = completion.network_failure() {
            self.record_subresource_network(failure.clone());
            return true;
        }
        if let Some(fetch) = completion.redirected_fetch() {
            if let Some(record) = fetch.network_failure_record("net::ERR_ABORTED") {
                self.record_subresource_network(record);
                return true;
            }
            return false;
        }
        let Some(snapshot) = completion.document_network().cloned() else {
            return false;
        };
        self.record_child_document_network_activity(completion.network_attribution(), snapshot)
    }

    pub(super) fn record_child_document_network_activity(
        &mut self,
        attribution: &ChildDocumentLoadNetworkAttribution,
        snapshot: crate::protocol_types::ChildFrameDocumentNetworkSnapshot,
    ) -> bool {
        let event = crate::protocol_types::ChildFrameDocumentNetworkActivitySnapshot {
            frame_id: attribution.frame_id().to_owned(),
            parent_frame_id: attribution.parent_frame_id().map(ToOwned::to_owned),
            loader_id: attribution.loader_id().to_owned(),
            snapshot,
        };
        if let Some(source_document) = self.root_document_lifecycle_identity() {
            #[cfg(test)]
            let event = event.clone();
            if self.append_live_turn_owner_action(
                crate::runtime::RendererOwnerAction::ChildFrameDocumentNetwork {
                    source_document,
                    event: Box::new(event),
                },
            ) {
                return true;
            }
        }
        #[cfg(test)]
        {
            self.completed_child_document_networks.push(event);
            true
        }
        #[cfg(not(test))]
        {
            panic!(
                "a production child Document network event must have a concrete renderer output sink"
            );
        }
    }

    pub(crate) fn discard_stale_child_document_load_completion(
        &mut self,
        target: ChildDocumentNavigationFetchTarget,
    ) {
        let Some(pending) = self
            .pending_child_document_navigations
            .get(&target.load_id())
            .filter(|pending| pending.target == target)
            .cloned()
        else {
            return;
        };
        self.pending_child_document_navigations
            .remove(&target.load_id());
        if pending.paused_fetch.is_some() {
            pending.resource_loader.cancel();
        }
        self.finish_pending_child_document_navigation_owner_request(&pending);
        self.clear_child_browsing_context_pending_document_load_if_matches(
            target.child_handle(),
            target.load_id(),
        );
        let _ = self.finish_child_frame_navigation_without_load_dispatch(
            target.child_handle(),
            target.navigation_load(),
        );
    }

    pub(crate) fn apply_current_child_document_load_completion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        completion: ChildDocumentLoadCompletion,
    ) -> ChildDocumentLoadApplication {
        if completion.redirected_fetch().is_none()
            && let Some(swap) = self.deferred_page_swap(OwnerDispatchScope::Child(
                completion.target().child_handle(),
            ))
        {
            swap.commit = Some(super::super::page_swap::DeferredCommit::Child(Box::new(
                completion,
            )));
            return ChildDocumentLoadApplication::Applied {
                followup: None,
                body_activity: ChildDocumentLoadBodyActivity::NoPageCodeOrEventDispatch,
            };
        }
        if completion.network_failure().is_some() {
            self.record_historical_child_document_load_network(&completion);
        }
        let (target, network_attribution, result, reserved_client) =
            completion.into_application_parts();
        let result = match result {
            Ok(ChildDocumentLoadOutcome::Redirect(fetch)) => {
                let handle = target.child_handle();
                if let Some(loader) = self.document_resource_loader_for_owner(target.task_owner()) {
                    let paused_fetch = self.start_child_document_fetch(
                        handle,
                        target.task_owner(),
                        &loader,
                        *fetch,
                    );
                    if let Some(pending) = self
                        .pending_child_document_navigations
                        .get_mut(&target.load_id())
                    {
                        pending.paused_fetch = paused_fetch;
                    }
                } else {
                    fetch.finish(Err(
                        "child navigation's initiating Document was retired".to_owned()
                    ));
                }
                return ChildDocumentLoadApplication::Applied {
                    followup: None,
                    body_activity: ChildDocumentLoadBodyActivity::NoPageCodeOrEventDispatch,
                };
            }
            result => result,
        };
        let loader_id = network_attribution.loader_id().to_owned();
        let mut pending = self
            .pending_child_document_navigations
            .remove(&target.load_id())
            .expect("authorized child document terminal must retain its pending navigation");
        assert_eq!(
            pending.target, target,
            "authorized child document terminal must consume its exact pending navigation"
        );
        self.finish_pending_child_document_navigation_owner_request(&pending);
        let handle = target.child_handle();
        let object_attribute_navigation = pending.initiator
            == ChildDocumentNavigationInitiator::FrameOwnerElement
            && self.child_browsing_context_host_is_object_element(handle);
        self.clear_child_browsing_context_pending_document_load_if_matches(
            handle,
            target.load_id(),
        );
        if pending
            .admitted_history_entry
            .as_ref()
            .is_some_and(|entry| {
                !self
                    .session_histories
                    .entry_is_current(super::super::OwnerDispatchScope::Child(handle), entry)
            })
        {
            // Author navigation while the response was in flight superseded
            // this participant. It cannot restore an old view or joint cursor.
            self.clear_child_browsing_context_pending_navigation(handle);
            if let Some(entry) = self.child_browsing_contexts.get_mut(&handle)
                && entry.navigation_entry_seed().session_history.admitted_entry
                    == pending.admitted_history_entry
            {
                entry.restore_navigation_entry_seed_from_committed();
            }
            let _ = self.finish_child_frame_navigation_without_load_dispatch(
                handle,
                target.navigation_load(),
            );
            return ChildDocumentLoadApplication::SupersededDuringApplication {
                completion: Box::new(ChildDocumentLoadCompletion::new(
                    target,
                    network_attribution,
                    result,
                )),
                body_activity: ChildDocumentLoadBodyActivity::NoPageCodeOrEventDispatch,
            };
        }
        let result = match result {
            Ok(ChildDocumentLoadOutcome::Loaded(mut loaded)) => {
                if self.bypass_content_security_policy() {
                    loaded
                        .policy_container
                        .clear_content_security_policy_for_bypass();
                }
                let ancestor_origins = self.child_document_frame_ancestor_origins(handle);
                let (report_only_violation, enforced_violation) = loaded
                    .policy_container
                    .navigation_response_frame_ancestors_check(
                        &loaded.final_url,
                        DocumentNavigationEmbeddingContext::Nested(&ancestor_origins),
                    )
                    .into_violations();
                let reports =
                    crate::content_security_policy::ContentSecurityPolicyReports::default();
                for violation in report_only_violation
                    .iter()
                    .chain(enforced_violation.iter())
                {
                    // The protected response never receives a Document when enforcement blocks
                    // it, so there is no target on which to dispatch a DOM event. Keep the
                    // violation observable to DevTools on the embedding frame owner instead.
                    // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
                    unsafe { &mut *self.document_runtime }
                        .record_content_security_policy_inspector_issue(Some(handle), violation);
                    let fields = ContentSecurityPolicyViolationEventFields {
                        status_code: i32::from(loaded.response_status.unwrap_or(0)),
                        ..ContentSecurityPolicyViolationEventFields::from_url_violation(violation)
                    };
                    send_content_security_policy_reports(
                        &reports,
                        pending.resource_loader.request_client(),
                        moli_url::WebOrigin::from_url(&loaded.final_url),
                        &fields,
                        &violation.report_uri_endpoints,
                        &violation.report_to_endpoints,
                    );
                }
                if let Some(violation) = enforced_violation.into_iter().next() {
                    tracing::debug!(directive = %violation.effective_directive,
                        url = %violation.blocked_uri, "child response blocked by frame-ancestors");
                    Ok(ChildDocumentLoadOutcome::blocked_response(
                        loaded.final_url,
                        loaded.document_network,
                        loaded.policy_container.required_content_security_policy,
                    ))
                } else {
                    Ok(ChildDocumentLoadOutcome::Loaded(loaded))
                }
            }
            result => result,
        };
        // A completed fetch can select object fallback without committing a
        // child document. There will be no child load to publish its timing.
        let mut object_fallback_network = None;
        let (result, object_fallback_required) = if object_attribute_navigation {
            match result {
                Ok(download @ ChildDocumentLoadOutcome::Download(_)) => (Ok(download), false),
                Ok(ChildDocumentLoadOutcome::Loaded(loaded)) => {
                    let failed_status = loaded
                        .document_network
                        .as_ref()
                        .map(|network| network.status)
                        .filter(|status| !(200..300).contains(status));
                    if let Some(status) = failed_status {
                        object_fallback_network = loaded.document_network;
                        (
                            Err(format!("object resource returned HTTP status {status}")),
                            true,
                        )
                    } else {
                        (Ok(ChildDocumentLoadOutcome::Loaded(loaded)), false)
                    }
                }
                Ok(ChildDocumentLoadOutcome::IgnoredNavigation { network, .. }) => {
                    object_fallback_network = Some(*network);
                    (
                        Err("object resource cannot be represented as a nested document".to_owned()),
                        true,
                    )
                }
                Ok(ChildDocumentLoadOutcome::BlockedResponse(mut document)) => {
                    if let Some(network) = document.document_network.take() {
                        self.record_child_document_network_activity(&network_attribution, network);
                    }
                    (
                        Err("object response blocked by Content Security Policy".to_owned()),
                        true,
                    )
                }
                Ok(outcome @ ChildDocumentLoadOutcome::Redirect(_)) => (Ok(outcome), false),
                Err(error) => (Err(error), true),
            }
        } else {
            (result, false)
        };
        if let Some(network) = object_fallback_network {
            if let Some(timing) = pending.frame_owner_resource_timing.take()
                && network.response_body.is_some()
            {
                self.record_frame_owner_response_timing(scope, &timing, &network, true);
            }
            self.record_child_document_network_activity(&network_attribution, network);
        }
        let creation_kind = if matches!(&result, Ok(ChildDocumentLoadOutcome::BlockedResponse(_))) {
            DocumentCreationKind::Error
        } else {
            DocumentCreationKind::Navigation
        };
        let document_credentialless = pending.document_credentialless;
        let credentialless_storage_nonce = pending.credentialless_storage_nonce;
        let replaces_existing_document = self
            .child_browsing_context_document_handle(handle)
            .is_some()
            || self
                .child_browsing_contexts
                .get(&handle)
                .is_some_and(|entry| entry.has_cached_snapshot());
        let window_commit_preflight = self.capture_child_document_window_commit_preflight(handle);
        let mut completed_document_network = None;
        let mut body = None;
        let mut response_links = crate::response_links::DocumentResponseLinks::default();
        let mut body_activity = ChildDocumentLoadBodyActivity::NoPageCodeOrEventDispatch;
        let snapshot_to_install = match result {
            Ok(ChildDocumentLoadOutcome::Redirect(_)) => {
                unreachable!("redirects retain the pending navigation")
            }
            Ok(
                outcome @ (ChildDocumentLoadOutcome::IgnoredNavigation { .. }
                | ChildDocumentLoadOutcome::Download(_)),
            ) => {
                let (network, download, timing_status) = match outcome {
                    ChildDocumentLoadOutcome::IgnoredNavigation {
                        network,
                        resource_timing_status,
                    } => (*network, None, resource_timing_status),
                    ChildDocumentLoadOutcome::Download(download) => {
                        let ChildDocumentDownload { network, response } = *download;
                        (network, Some(response), None)
                    }
                    _ => unreachable!("only non-committing outcomes enter this branch"),
                };
                if let Some((timing, response_status)) = pending
                    .frame_owner_resource_timing
                    .take()
                    .zip(timing_status)
                {
                    self.record_no_content_frame_owner_resource_timing(
                        scope,
                        &timing,
                        &network,
                        response_status,
                    );
                }
                self.record_child_document_network_activity(&network_attribution, network);
                if let Some(response) = download {
                    self.record_pending_download_activation(
                        crate::runtime::RendererPendingDownloadActivation::new(
                            response.final_url.clone(),
                            Some(network_attribution.frame_id().to_owned()),
                            None,
                            Some(response),
                        ),
                    );
                }
                crate::context_bootstrap::finish_joint_history_without_document_commit(
                    scope,
                    self,
                    super::super::OwnerDispatchScope::Child(handle),
                );
                self.clear_child_browsing_context_pending_navigation(handle);
                if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
                    entry.restore_navigation_entry_seed_from_committed();
                }
                self.sync_existing_child_browsing_context_window_state(scope, handle);
                self.reject_replaced_service_worker_child_client_navigation(
                    handle,
                    "Cannot navigate to URL.".to_owned(),
                );
                let _ = self.finish_child_frame_navigation_without_load_dispatch(
                    handle,
                    target.navigation_load(),
                );
                return ChildDocumentLoadApplication::Applied {
                    followup: None,
                    body_activity,
                };
            }
            Ok(
                ChildDocumentLoadOutcome::Loaded(loaded)
                | ChildDocumentLoadOutcome::BlockedResponse(loaded),
            ) => {
                let mut loaded = *loaded;
                let sandbox = self
                    .child_browsing_context_sandbox_policy_from_owner(handle)
                    .with_response_content_security_policy(loaded.policy_container.sandbox);
                let final_url = child_document_final_url_with_request_fragment(
                    loaded.final_url.clone(),
                    &pending.target_url,
                );
                let page_swap = self.page_swap_navigation_for_child(
                    handle,
                    &final_url,
                    creation_kind != DocumentCreationKind::Error
                        && !sandbox.forces_opaque_origin
                        && !loaded.cross_origin_redirect,
                );
                if self.dispatch_child_browsing_context_unload_lifecycle_if_needed(
                    scope, handle, page_swap,
                ) {
                    body_activity = ChildDocumentLoadBodyActivity::PageCodeOrEventDispatch;
                }
                if !self.child_document_window_commit_preflight_is_current(
                    handle,
                    &window_commit_preflight,
                ) || self.current_child_navigation_load(handle) != Some(target.navigation_load())
                {
                    let _ = self.finish_child_frame_navigation_without_load_dispatch(
                        handle,
                        target.navigation_load(),
                    );
                    return ChildDocumentLoadApplication::SupersededDuringApplication {
                        completion: Box::new(ChildDocumentLoadCompletion::new(
                            target,
                            network_attribution,
                            Ok(ChildDocumentLoadOutcome::from_prepared_document(
                                loaded,
                                creation_kind,
                            )),
                        )),
                        body_activity,
                    };
                }
                let permissions_policy = self
                    .child_browsing_context_permissions_policy_for_document(
                        handle,
                        &super::super::ChildBrowsingContextBootstrap::Url(final_url.clone()),
                        sandbox,
                        &loaded.policy_container.permissions_policy,
                    );
                self.clear_child_browsing_context_pending_navigation(handle);
                let Some(entry) = self.child_browsing_contexts.get_mut(&handle) else {
                    let _ = self.finish_child_frame_navigation_without_load_dispatch(
                        handle,
                        target.navigation_load(),
                    );
                    return ChildDocumentLoadApplication::SupersededDuringApplication {
                        completion: Box::new(ChildDocumentLoadCompletion::new(
                            target,
                            network_attribution,
                            Ok(ChildDocumentLoadOutcome::from_prepared_document(
                                loaded,
                                creation_kind,
                            )),
                        )),
                        body_activity,
                    };
                };
                entry.set_document_permissions_policy(permissions_policy);
                entry.commit_pending_child_document_load(
                    &final_url,
                    &loaded.policy_container,
                    sandbox,
                    document_credentialless,
                    credentialless_storage_nonce,
                );
                let resource_was_cached = loaded
                    .document_network
                    .as_ref()
                    .is_some_and(|network| network.from_cache);
                body = super::response_body::PendingChildDocumentBody::start(
                    &mut loaded,
                    &mut pending,
                    &network_attribution,
                );
                response_links = loaded.response_links;
                completed_document_network = loaded.document_network;
                let snapshot = super::super::ChildBrowsingContextSnapshot::with_content(
                    final_url,
                    loaded.content,
                    loaded.content_type,
                    loaded.character_set,
                )
                .with_response_status(loaded.response_status)
                .with_resource_was_cached(resource_was_cached);
                self.cache_child_snapshot_with_current_document_policy(handle, snapshot)
            }
            Err(error) => {
                if self.dispatch_child_browsing_context_unload_lifecycle_if_needed(
                    scope,
                    handle,
                    PageSwapNavigation::default(),
                ) {
                    body_activity = ChildDocumentLoadBodyActivity::PageCodeOrEventDispatch;
                }
                if !self.child_document_window_commit_preflight_is_current(
                    handle,
                    &window_commit_preflight,
                ) || self.current_child_navigation_load(handle) != Some(target.navigation_load())
                {
                    let _ = self.finish_child_frame_navigation_without_load_dispatch(
                        handle,
                        target.navigation_load(),
                    );
                    return ChildDocumentLoadApplication::SupersededDuringApplication {
                        completion: Box::new(ChildDocumentLoadCompletion::new(
                            target,
                            network_attribution,
                            Err(error),
                        )),
                        body_activity,
                    };
                }
                tracing::debug!(
                    ?handle,
                    url = %pending.target_url,
                    error,
                    "child document load failed"
                );
                self.clear_child_browsing_context_pending_navigation(handle);
                let Some(entry) = self.child_browsing_contexts.get_mut(&handle) else {
                    let _ = self.finish_child_frame_navigation_without_load_dispatch(
                        handle,
                        target.navigation_load(),
                    );
                    return ChildDocumentLoadApplication::SupersededDuringApplication {
                        completion: Box::new(ChildDocumentLoadCompletion::new(
                            target,
                            network_attribution,
                            Err(error),
                        )),
                        body_activity,
                    };
                };
                entry.clear_cached_snapshot();
                crate::context_bootstrap::finish_joint_history_without_document_commit(
                    scope,
                    self,
                    super::super::OwnerDispatchScope::Child(handle),
                );
                self.reject_replaced_service_worker_child_client_navigation(
                    handle,
                    format!("Cannot navigate to URL: {error}"),
                );
                let _ = self.finish_child_frame_navigation_without_load_dispatch(
                    handle,
                    target.navigation_load(),
                );
                if object_fallback_required {
                    self.enter_object_fallback_state(scope, handle);
                    if let Some(event) = construct_original_event(scope, "error") {
                        let host_ptr: *mut PageScriptHost = self;
                        let runtime = unsafe { &mut *self.document_runtime };
                        let _ = runtime.dispatch_public_event_best_effort(
                            scope,
                            host_ptr,
                            EventTargetHandle::Node(handle),
                            event,
                            "object resource error event",
                        );
                        body_activity = ChildDocumentLoadBodyActivity::PageCodeOrEventDispatch;
                    }
                    return ChildDocumentLoadApplication::Applied {
                        followup: None,
                        body_activity,
                    };
                }
                None
            }
        };
        let mut initial_classic_ready_work = None;
        let mut parser_stop_action = None;
        let mut owner_transition = None;
        if let Some(snapshot) = snapshot_to_install.as_ref() {
            // Publish navigation start, main-resource Network facts and commit
            // as one owner action before parsing can publish descendants.
            let streaming = body.is_some();
            let document_network = completed_document_network.as_ref().map(|network| {
                let mut snapshot = network.clone();
                if streaming {
                    snapshot.phase =
                        crate::protocol_types::ChildFrameDocumentNetworkPhase::ResponseStarted;
                }
                crate::protocol_types::ChildFrameDocumentNetworkActivitySnapshot {
                    frame_id: network_attribution.frame_id().to_owned(),
                    parent_frame_id: network_attribution.parent_frame_id().map(ToOwned::to_owned),
                    loader_id: network_attribution.loader_id().to_owned(),
                    snapshot,
                }
            });
            let window_commit = self
                .plan_child_document_window_commit(
                    handle,
                    snapshot,
                    window_commit_preflight,
                    creation_kind,
                    Some(loader_id),
                )
                .with_navigation_resources(document_network, reserved_client, body);
            let Some(install) = self.install_child_browsing_context_current_document_from_snapshot(
                scope,
                handle,
                snapshot,
                window_commit,
                false,
                Some(pending.resource_loader.clone()),
            ) else {
                if let Some(network) = completed_document_network {
                    self.record_child_document_network_activity(&network_attribution, network);
                }
                return ChildDocumentLoadApplication::Applied {
                    followup: None,
                    body_activity,
                };
            };
            initial_classic_ready_work = install.initial_classic_ready_work;
            parser_stop_action = install.parser_stop_action;
            owner_transition = Some(install.owner_transition);
            // A streaming parser binds its own timing when it reaches EOF,
            // which may already have happened during installation.
            if !streaming
                && let Some(current_owner) = install.owner_transition.current_owner()
                && let Some(entry) = self.child_browsing_contexts.get_mut(&handle)
            {
                let frame_owner_resource_timing = pending
                    .frame_owner_resource_timing
                    .take()
                    .zip(completed_document_network)
                    .map(|(timing, network)| timing.complete(current_owner, network));
                entry.bind_completed_frame_owner_resource_timing(frame_owner_resource_timing);
            }
        } else {
            if replaces_existing_document {
                self.disconnect_shared_worker_clients_for_child_context(handle);
            }
            self.clear_child_window_event_listeners(handle);
            self.clear_child_browsing_context_current_document(handle);
            self.register_or_update_service_worker_child_client(handle);
        }
        self.complete_pending_service_worker_child_client_navigation(handle);
        self.sync_existing_child_browsing_context_window_state(scope, handle);
        if let Some(current_owner) = owner_transition
            .as_ref()
            .and_then(|transition| transition.current_owner())
        {
            // The navigation's reserved Service Worker client must be promoted
            // before header hints capture the new Document's controller.
            crate::network_host::start_document_response_links(
                scope,
                self,
                super::super::WindowDocumentTaskTarget::new(
                    super::super::WindowDocumentOwner::Frame(current_owner),
                    super::super::OwnerDispatchScope::Child(handle),
                ),
                &response_links,
            );
        }
        if parser_stop_action.is_none() && initial_classic_ready_work.is_none() {
            let _ = self.queue_child_document_complete_lifecycle_if_ready(handle);
        }
        ChildDocumentLoadApplication::Applied {
            followup: Some(Box::new(AppliedChildDocumentLoadCompletion::new(
                initial_classic_ready_work,
                parser_stop_action,
                owner_transition,
            ))),
            body_activity,
        }
    }

    fn finish_pending_child_document_navigation_owner_request(
        &mut self,
        pending: &PendingChildDocumentNavigation,
    ) {
        let _ = self.frame_owner_store.finish_document_request(
            pending.target.task_owner().document_id,
            pending.target.request_id(),
        );
    }

    fn child_document_frame_ancestor_origins(&self, handle: DomHandle) -> Vec<Option<url::Url>> {
        let mut ancestors = Vec::new();
        let mut current = handle;
        for _ in 0..=self.child_browsing_contexts.len() {
            let parent = self.child_browsing_context_parent_handle(current);
            let owner_scope = match parent {
                Some(parent) => OwnerDispatchScope::Child(parent),
                None => self.child_browsing_context_popup_owner_id(current).map_or(
                    OwnerDispatchScope::Top,
                    OwnerDispatchScope::LightweightPopup,
                ),
            };
            let origin = self
                .window_access_origin_for_dispatch_scope(owner_scope)
                .and_then(|origin| {
                    let serialized = origin.serialized_origin();
                    (serialized != "null")
                        .then(|| url::Url::parse(&serialized).ok())
                        .flatten()
                });
            ancestors.push(origin);
            let Some(parent) = parent else {
                break;
            };
            current = parent;
        }
        ancestors
    }

    /// Starts a child navigation request, or holds it at CDP Fetch's request
    /// stage and returns the pause id. Disabling Fetch leaves a valid
    /// navigation running; losing its initiating owner cancels the navigation.
    fn start_child_document_fetch(
        &mut self,
        handle: DomHandle,
        initiating_owner: crate::frame_owner_model::FrameDocumentTaskOwner,
        initiating_loader: &crate::network::context::DocumentResourceLoader,
        mut fetch: ChildDocumentFetch,
    ) -> Option<u64> {
        if let Some(request) = fetch.request.as_mut() {
            let is_http = matches!(request.request().url.scheme(), "http" | "https");
            request.set_caller_follows_redirects(is_http);
        }
        let Some(request) = fetch.request.as_ref().filter(|request| {
            matches!(request.request().url.scheme(), "http" | "https")
                && self.should_intercept_subresource(SubresourceResourceType::Document)
        }) else {
            fetch.start();
            return None;
        };
        let Some(dispatch_scope) = self.owner_dispatch_scope_for_node(handle) else {
            fetch.resource_loader.cancel();
            fetch.finish(Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned()));
            return None;
        };
        let Some(load) = initiating_loader.register_load(
            crate::network::loads::ResourceLoadKind::Document,
            crate::network::loads::ResourceLoadDisposition::Ordinary,
            None,
        ) else {
            fetch.resource_loader.cancel();
            fetch.finish(Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned()));
            return None;
        };
        let info = PendingSubresourceFetchInfo {
            load_metadata: Some(request.request().load_metadata()),
            internal_id: 0,
            network_request_handle: None,
            frame_id: Some(fetch.network_attribution.frame_id().to_owned()),
            document_url: request.request().url.clone(),
            url: request.request().url.clone(),
            websocket_socket_id: None,
            method: request.request().method.clone(),
            request_headers: request.request().request_headers.clone(),
            request_body: request.request().body.clone(),
            resource_type: SubresourceResourceType::Document,
            request_cookie_report: None,
        };
        Some(self.record_pending_child_document_fetch(
            crate::native_bridge::WindowDocumentNetworkRequestIdentity::new(
                crate::native_bridge::WindowDocumentOwner::Frame(initiating_owner),
                dispatch_scope,
            ),
            load,
            initiating_loader.fetch_context().request_origin(),
            info,
            fetch,
        ))
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn fail_child_document_fetch(
        &mut self,
        internal_id: u64,
        fetch: ChildDocumentFetch,
        error_text: String,
    ) {
        fetch.finish(Err(error_text));
        self.record_pending_subresource_continue_event(
            PendingSubresourceContinueEvent::Completed { internal_id },
        );
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn fulfill_child_document_fetch(
        &mut self,
        internal_id: u64,
        mut fetch: ChildDocumentFetch,
        mut head: moli_fetch::ResponseHead,
        body: Vec<u8>,
    ) {
        fetch.discard_response_body();
        let requested_url = fetch.request().map(|request| request.url.clone());
        let result = match fetch.request.take() {
            Some(request) => fetch
                .resource_loader
                .note_external_response_ready()
                .map_err(|error| error.to_string())
                .and_then(|()| {
                    head.cookie_set_reports = fetch
                        .resource_loader
                        .request_client()
                        .apply_intercepted_response_effects(
                            || request.request().clone(),
                            &head.final_url,
                            head.status,
                            &head.headers,
                            moli_fetch::InterceptedResponseKind::Fulfill,
                        )
                        .map_err(|error| error.to_string())?;
                    fetch.accept_response(
                        request,
                        crate::protocol_types::NavigationResponse::from_head_and_materialized_body(
                            head,
                            moli_fetch::ResponseBody::materialized_bytes(body),
                        )
                        .with_redirect_source(moli_fetch::RedirectSource::SyntheticResponse),
                    )
                }),
            None => Err(UNSUPPORTED_CHILD_DOCUMENT_BOOTSTRAP.to_owned()),
        };
        if fetch.reserved_service_worker_client.is_none()
            && matches!(&result, Ok(Some(ChildDocumentLoadOutcome::Loaded(_))))
            && let Some(url) = requested_url
            && let Some((storage_key, destination)) = fetch.request().and_then(|request| {
                Some((
                    request.network_partition_key()?.to_owned(),
                    request.navigation_destination(),
                ))
            })
        {
            // A request-stage fulfillment still commits a client in this
            // scope, even though no Service Worker fetch event is dispatched.
            let loader = fetch.resource_loader.clone();
            loader.spawn_resource_task(async move {
                fetch.reserved_service_worker_client = tokio::select! {
                    biased;
                    () = fetch.resource_loader.cancelled() => {
                        fetch.finish(Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned()));
                        return;
                    }
                    client = fetch.browser_context_runtime.reserve_service_worker_navigation_client(
                        &url, storage_key, ServiceWorkerClientFrameType::Nested, destination,
                        fetch.resource_loader.request_client().bypass_service_worker(),
                    ) => client,
                };
                fetch.complete_hop(result);
            });
        } else {
            fetch.complete_hop(result);
        }
        self.record_pending_subresource_continue_event(
            PendingSubresourceContinueEvent::Completed { internal_id },
        );
    }
}

const UNSUPPORTED_CHILD_DOCUMENT_BOOTSTRAP: &str =
    "unsupported child document navigation bootstrap";

/// A child navigation request, prepared before it leaves the renderer so CDP
/// Fetch can hold it. Every outcome reaches the navigation as a load
/// completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::native_bridge::context_host) struct ChildNavigationDownloadPolicy {
    pub(super) source_allows: bool,
    pub(super) target_allows: bool,
    pub(super) bypass_response_csp: bool,
}

impl ChildNavigationDownloadPolicy {
    fn allows_response(self, policy: &DocumentPolicyContainer) -> bool {
        self.source_allows
            && self.target_allows
            && (self.bypass_response_csp || policy.sandbox.allows_downloads)
    }
}

impl PageScriptHost {
    pub(in crate::native_bridge::context_host) fn capture_child_navigation_download_policy(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) -> ChildNavigationDownloadPolicy {
        ChildNavigationDownloadPolicy {
            source_allows: self.current_document_allows_downloads(scope),
            target_allows: self
                .child_browsing_context_sandbox_policy_from_owner(handle)
                .allows_downloads,
            bypass_response_csp: self.bypass_content_security_policy(),
        }
    }

    /// Hyperlink/form activation uses the element's Document, which can differ
    /// from the script realm invoking click() or submit().
    pub(crate) fn set_pending_child_navigation_download_source(
        &mut self,
        handle: DomHandle,
        source: DomHandle,
    ) {
        let allows = self.document_allows_downloads_for_handle(source);
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle)
            && let Some(policy) = &mut entry.pending_download_policy
        {
            policy.source_allows = allows;
        }
    }

    pub(in crate::native_bridge::context_host) fn remember_child_navigation_download_policy(
        &mut self,
        handle: DomHandle,
        policy: ChildNavigationDownloadPolicy,
        queued: bool,
    ) -> bool {
        if queued && let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.pending_download_policy = Some(policy);
        }
        queued
    }
}

pub(crate) struct ChildDocumentFetch {
    initial_request: Option<std::sync::Arc<moli_fetch::DispatchedRequest>>,
    response_body: Option<crate::network::ResourceInterceptionBody>,
    download_policy: ChildNavigationDownloadPolicy,
    blob_resource: Option<crate::RendererBlobUrlResource>,
    source_policy: Option<crate::runtime::RendererNavigationPolicy>,
    target_snapshot: ChildNavigationTargetSnapshot,
    timing_origin: moli_url::WebOrigin,
    target: ChildDocumentNavigationFetchTarget,
    network_attribution: ChildDocumentLoadNetworkAttribution,
    request: Option<crate::network::navigation::NavigationInterception>,
    network_info: Option<PendingSubresourceFetchInfo>,
    redirect: Option<crate::protocol_types::NavigationRedirect>,
    reserved_service_worker_client: Option<crate::runtime::RendererReservedServiceWorkerClient>,
    browser_context_runtime: crate::runtime::RendererBrowserContextRuntime,
    resource_loader: crate::network::navigation::NavigationResourceLoader,
    completion_tx: crate::page_task_queue::RendererResourceCompletionSender,
    encoding_context: super::encoding::ChildDocumentEncodingContext,
}

impl std::fmt::Debug for ChildDocumentFetch {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChildDocumentFetch")
            .field("target", &self.target)
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

impl ChildDocumentFetch {
    pub(crate) fn request(&self) -> Option<&moli_fetch::Request> {
        self.request.as_ref().map(|request| request.request())
    }

    pub(crate) fn set_network_info(&mut self, info: PendingSubresourceFetchInfo) {
        self.network_info = Some(info);
    }

    pub(crate) fn take_request_metadata(
        &mut self,
    ) -> crate::protocol_types::ChildDocumentFetchRequest {
        crate::protocol_types::ChildDocumentFetchRequest {
            loader_id: self.network_attribution.loader_id().to_owned(),
            redirect: self.redirect.take(),
        }
    }

    pub(crate) fn update_intercepted_request(
        &mut self,
        request: moli_fetch::Request,
        snapshot: &PendingSubresourceFetchInfo,
    ) {
        if let Some(interception) = self.request.as_mut() {
            // The continuation already applied overrides to a clone of this
            // hop. Preserve its upload source when only headers or URL changed.
            *interception.request_mut() = request;
            if let Some(info) = self.network_info.as_mut() {
                info.clone_from(snapshot);
            }
        }
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn set_auth(
        &mut self,
        auth: crate::SubresourceAuthCredentials,
    ) -> Result<(), String> {
        self.resource_loader
            .restart_after_response()
            .map_err(|error| error.to_string())?;
        if let Some(request) = self.request.as_mut() {
            request.request_mut().set_auth(Some(auth.into()));
        }
        Ok(())
    }

    /// The navigation retains its executor; only an owned transfer future leaves the Page.
    pub(crate) fn response_future(
        &self,
    ) -> impl std::future::Future<Output = crate::types::AsyncSubresourceFetchResult> + Send + 'static
    {
        let response = self
            .request
            .as_ref()
            .filter(|request| !request.request().auth_requires_buffered_transport())
            .map(|request| request.fetch_streaming());
        let buffered = self
            .request
            .as_ref()
            .filter(|request| request.request().auth_requires_buffered_transport())
            .map(|request| request.fetch_buffered());
        let service_worker_request = self.request().cloned();
        let existing_client_id = self
            .reserved_service_worker_client
            .as_ref()
            .map(|client| client.id());
        let blob_request = self.request.as_ref().and_then(|request| {
            self.blob_resource
                .as_ref()
                .map(|resource| (resource.clone(), request.request().clone()))
        });
        let runtime = self.browser_context_runtime.clone();
        let loader = self.resource_loader.clone();
        let completion_tx = self.completion_tx.clone();
        let observed_redirect_start = self
            .request()
            .map_or(0, |request| request.redirect_chain().len());
        Box::pin(async move {
            use crate::types::AsyncSubresourceFetchResult;
            let mut reserved_client = None;
            let mut body = None;
            let transfer = async {
                if response.is_none() && buffered.is_none() {
                    return Err(UNSUPPORTED_CHILD_DOCUMENT_BOOTSTRAP.to_owned());
                }
                if let Some((resource, request)) = blob_request
                    && let Some(response) = resource
                        .response(
                            &request.url,
                            &request.method,
                            &request.request_headers.to_byte_strings(),
                        )
                        .await
                {
                    return response.map(Into::into).map_err(|error| error.to_string());
                }
                if let Some(request) = service_worker_request {
                    if existing_client_id.is_none()
                        && let Some(storage_key) = request.network_partition_key()
                    {
                        reserved_client = runtime
                            .reserve_service_worker_navigation_client(
                                &request.url,
                                storage_key.to_owned(),
                                ServiceWorkerClientFrameType::Nested,
                                request.navigation_destination(),
                                loader.request_client().bypass_service_worker(),
                            )
                            .await;
                    }
                    let client_id = existing_client_id
                        .or_else(|| reserved_client.as_ref().map(|client| client.id()));
                    if let Some(client_id) = client_id
                        && let Some(response) = runtime
                            .fetch_service_worker_child_main_resource_for_reserved_client(
                                client_id,
                                &request,
                                &loader,
                                completion_tx,
                            )
                            .await
                            .map_err(|error| error.to_string())?
                    {
                        loader
                            .note_service_worker_response_ready()
                            .map_err(|error| error.to_string())?;
                        return Ok(response);
                    }
                }
                // Curl-managed multi-round authentication requires its buffered
                // transport, just as in controlled XHR. Preserve that contract.
                if let Some(buffered) = buffered {
                    let (response, observations) = buffered
                        .await
                        .map_err(|error| error.to_string())?
                        .into_parts_with_observation_journal();
                    let (head, bytes) = response.into_body();
                    return Ok(child_document_navigation_response(
                        head,
                        bytes,
                        &observations,
                        observed_redirect_start,
                    ));
                }
                let response = response.expect("a supported transfer was prepared above");
                let (response, observations) = response
                    .await
                    .map_err(|error| error.to_string())?
                    .into_parts_with_observation_journal();
                let head = response.head();
                // A caller-owned redirect advances on headers, not after an
                // intermediate response body (which may never finish).
                if matches!(head.status, 301 | 302 | 303 | 307 | 308)
                    && head
                        .headers
                        .iter()
                        .any(|(name, _)| name.eq_ignore_ascii_case("location"))
                {
                    drop(response);
                    return Ok(child_document_navigation_response(
                        head,
                        moli_fetch::ResponseBody::materialized_bytes(Vec::new()),
                        &observations,
                        observed_redirect_start,
                    ));
                }
                if !matches!(head.status, 204 | 205)
                    && (moli_web_mime::response_headers_indicate_attachment_download(&head.headers)
                        || (super::response_body::can_stream(&head)
                            && !response.body_chunk_stream_is_exhausted()
                            && !response
                                .cancellation_handle()
                                .response_completion_is_committed()))
                {
                    body = Some(crate::network::ResourceInterceptionBody::new(
                        response,
                        loader.request_client().disk_pool(),
                    ));
                    return Ok(child_document_navigation_response(
                        head,
                        moli_fetch::ResponseBody::materialized_bytes(Vec::new()),
                        &observations,
                        observed_redirect_start,
                    ));
                }
                let response = response
                    .into_materialized_raw_response()
                    .await
                    .map_err(|error| error.to_string())?;
                let (head, bytes) = response.into_body();
                Ok(child_document_navigation_response(
                    head,
                    bytes,
                    &observations,
                    observed_redirect_start,
                ))
            };
            let result = tokio::select! {
                biased;
                () = loader.cancelled() => Err(moli_fetch::NET_ERR_ABORTED_ERROR_TEXT.to_owned()),
                result = transfer => result,
            };
            match result {
                Ok(response) => AsyncSubresourceFetchResult::ChildDocumentResponse {
                    response,
                    body,
                    reserved_client,
                },
                Err(error) => AsyncSubresourceFetchResult::Failure(error),
            }
        })
    }

    pub(crate) fn bind_response_resources(
        &mut self,
        body: Option<crate::network::ResourceInterceptionBody>,
        reserved_client: Option<crate::runtime::RendererReservedServiceWorkerClient>,
    ) {
        self.response_body = body;
        if let Some(client) = reserved_client {
            self.reserved_service_worker_client = Some(client);
        }
    }

    pub(crate) fn response_body(&self) -> Option<&crate::network::ResourceInterceptionBody> {
        self.response_body.as_ref()
    }

    pub(crate) fn discard_response_body(&mut self) {
        if let Some(body) = self.response_body.take() {
            body.cancel();
        }
    }

    fn complete_transfer(mut self, result: crate::types::AsyncSubresourceFetchResult) {
        use crate::types::AsyncSubresourceFetchResult;
        let result = match result {
            AsyncSubresourceFetchResult::Response(response) => Ok(response),
            AsyncSubresourceFetchResult::ChildDocumentResponse {
                response,
                body,
                reserved_client,
            } => {
                self.bind_response_resources(body, reserved_client);
                Ok(response)
            }
            AsyncSubresourceFetchResult::Failure(error)
            | AsyncSubresourceFetchResult::PreloadFailure(error) => Err(error),
            AsyncSubresourceFetchResult::Image { .. } => {
                unreachable!("child navigation cannot receive an image result")
            }
        };
        self.complete_response(result);
    }

    pub(crate) fn complete_response(
        mut self,
        response: Result<crate::protocol_types::NavigationResponse, String>,
    ) {
        // Response-stage overrides can change both MIME and disposition.
        // Choose the parser only after the final headers and sniffing prefix.
        if response.as_ref().is_ok_and(|response| {
            !matches!(response.status, 204 | 205)
                && !moli_web_mime::response_headers_indicate_attachment_download(&response.headers)
        }) && let Some(body) = self.response_body.take()
        {
            let loader = self.resource_loader.clone();
            loader.spawn_resource_task(async move {
                let result = async {
                    let response = response?;
                    let (bytes, stream) =
                        super::response_body::read_prefix(&response.head(), body).await?;
                    self.response_body = stream;
                    Ok(
                        crate::protocol_types::NavigationResponse::from_head_and_materialized_body(
                            response.head(),
                            moli_fetch::ResponseBody::materialized_bytes(bytes),
                        )
                        .with_network_request_extra_info(
                            response.network_request_extra_info().cloned(),
                        )
                        .with_network_response_extra_info(
                            response.network_response_extra_info().cloned(),
                        ),
                    )
                }
                .await;
                self.complete_prepared_response(result);
            });
            return;
        }
        self.complete_prepared_response(response);
    }

    fn complete_prepared_response(
        mut self,
        response: Result<crate::protocol_types::NavigationResponse, String>,
    ) {
        let result = response.and_then(|response| {
            let request = self
                .request
                .take()
                .ok_or_else(|| UNSUPPORTED_CHILD_DOCUMENT_BOOTSTRAP.to_owned())?;
            self.accept_response(request, response)
        });
        self.complete_hop(result);
    }

    fn start(self) {
        let resource_loader = self.resource_loader.clone();
        let response = self.response_future();
        resource_loader.spawn_resource_task(async move {
            self.complete_transfer(response.await);
        });
    }

    fn accept_response(
        &mut self,
        mut request: crate::network::navigation::NavigationInterception,
        response: crate::protocol_types::NavigationResponse,
    ) -> Result<Option<ChildDocumentLoadOutcome>, String> {
        self.initial_request.get_or_insert_with(|| {
            let request = request.request();
            request.capture_dispatched_request(request.request_headers.to_byte_strings())
        });
        let network_response_extra_info = response.network_response_extra_info().cloned();
        let redirect_source = response.redirect_source();
        let (mut head, body) = response.into_body();
        if let Some(redirect) = request
            .follow_redirect_with_response_extra_info(
                &head,
                redirect_source,
                network_response_extra_info.clone(),
            )
            .map_err(|error| error.to_string())?
        {
            self.discard_response_body();
            self.redirect = Some(redirect);
            self.request = Some(request);
            return Ok(None);
        }
        let navigation_url = request.navigation_url(&head);
        let request = request.request();
        if head.redirect_chain.len() < request.redirect_chain().len() {
            head.redirect_chain = request.redirect_chain().to_vec();
        }
        let initial_request = self
            .initial_request
            .as_ref()
            .expect("initial request captured above");
        let resource_timing_status = if matches!(head.status, 204 | 205) {
            request.request_origin().and_then(|origin| {
                let mut timing_head = head.clone();
                if timing_head.redirect_chain.len() < request.redirect_chain().len() {
                    timing_head.redirect_chain = request.redirect_chain().to_vec();
                }
                timing_head.timing_allow_passed(origin).then(|| {
                    if timing_head.url_list().has_cross_origin_url(origin) {
                        0
                    } else {
                        timing_head.status
                    }
                })
            })
        } else {
            None
        };
        child_document_load_outcome_from_response(
            ChildDocumentRequestSnapshot {
                request: request.clone(),
                initial_request: Some(initial_request.clone()),
                target: self.target_snapshot.clone(),
                source_policy: self.source_policy.clone(),
            },
            head,
            body,
            navigation_url,
            ChildDocumentTiming {
                origin: Some(&self.timing_origin),
                response: self.resource_loader.response_timing(),
            },
            &self.encoding_context,
            self.download_policy,
            self.response_body.take(),
            resource_timing_status,
            network_response_extra_info,
        )
        .map(Some)
    }

    fn complete_hop(mut self, result: Result<Option<ChildDocumentLoadOutcome>, String>) {
        match result {
            Ok(None) => {
                self.reserved_service_worker_client = None;
                let target = self.target;
                let attribution = self.network_attribution.clone();
                let sender = self.completion_tx.clone();
                let _ = sender.send_child_document(ChildDocumentLoadCompletion::new(
                    target,
                    attribution,
                    Ok(ChildDocumentLoadOutcome::Redirect(Box::new(self))),
                ));
            }
            Ok(Some(outcome)) => self.finish(Ok(outcome)),
            Err(error) => self.finish(Err(error)),
        }
    }

    pub(crate) fn network_failure_record(
        &self,
        error: &str,
    ) -> Option<crate::types::SubresourceNetworkRecord> {
        let info = self.network_info.as_ref()?;
        let record = crate::types::SubresourceNetworkRecord::failure(
            info.frame_id.clone(),
            info.document_url.clone(),
            info.url.clone(),
            info.method.clone(),
            info.request_headers.clone(),
            info.request_body.clone(),
            SubresourceResourceType::Document,
            error.to_owned(),
        )
        .with_load_metadata(info.load_metadata);
        Some(match info.network_request_handle {
            Some(handle) => record.with_request_handle(handle),
            None => record,
        })
    }

    fn finish(self, result: Result<ChildDocumentLoadOutcome, String>) {
        let failure = result
            .as_ref()
            .err()
            .and_then(|error| self.network_failure_record(error));
        let reserved_client = if matches!(&result, Ok(ChildDocumentLoadOutcome::Loaded(_))) {
            self.reserved_service_worker_client
        } else {
            None
        };
        let _ = self.completion_tx.send_child_document(
            ChildDocumentLoadCompletion::new(self.target, self.network_attribution, result)
                .with_network_failure(failure)
                .with_reserved_client(reserved_client),
        );
    }
}

fn child_document_navigation_response(
    mut head: moli_fetch::ResponseHead,
    body: moli_fetch::ResponseBody,
    observations: &moli_fetch::NetworkObservationJournal,
    observed_redirect_start: usize,
) -> crate::protocol_types::NavigationResponse {
    let observed_response = |hop, cookie_set_reports| {
        if observations.truncated() || observations.terminal_response_is_failed_proxy_connect() {
            return None;
        }
        let exchange = observations.exchanges_for_redirect_hop(hop).next_back()?;
        let response = exchange.response()?;
        Some(moli_fetch::NetworkResponseExtraInfo {
            request_extra_info: moli_fetch::NetworkRequestExtraInfo {
                headers: exchange.request().headers().to_vec(),
                cookie_report: exchange
                    .request()
                    .cookie_report()
                    .cloned()
                    .unwrap_or_default(),
            },
            status: response.status(),
            headers: response.headers().to_vec(),
            cookie_set_reports,
        })
    };
    // Earlier caller-owned hops already carry their own observations. One
    // logical hop can contain several authentication exchanges or no network IO.
    for (index, redirect) in head
        .redirect_chain
        .iter_mut()
        .enumerate()
        .skip(observed_redirect_start)
    {
        redirect.response_extra_info =
            observed_response(index, redirect.cookie_set_reports.clone());
        let has_extra_info =
            redirect.response_extra_info.is_some() && !redirect.source.is_internal();
        redirect.network_extra_info_available = has_extra_info;
        redirect.redirect_has_extra_info = has_extra_info;
    }
    let extra_info = observed_response(head.redirect_chain.len(), head.cookie_set_reports.clone());
    crate::protocol_types::NavigationResponse::from_head_and_materialized_body(head, body)
        .with_network_request_extra_info(
            extra_info
                .as_ref()
                .map(|info| info.request_extra_info.clone()),
        )
        .with_network_response_extra_info(extra_info)
}

struct ChildDocumentTiming<'a> {
    origin: Option<&'a moli_url::WebOrigin>,
    response: moli_fetch::FetchResponseTiming,
}

struct ChildDocumentRequestSnapshot {
    request: moli_fetch::Request,
    initial_request: Option<std::sync::Arc<moli_fetch::DispatchedRequest>>,
    target: ChildNavigationTargetSnapshot,
    source_policy: Option<crate::runtime::RendererNavigationPolicy>,
}

fn child_document_load_outcome_from_response(
    request: ChildDocumentRequestSnapshot,
    head: moli_fetch::ResponseHead,
    body: moli_fetch::ResponseBody,
    navigation_url: url::Url,
    timing: ChildDocumentTiming<'_>,
    encoding_context: &super::encoding::ChildDocumentEncodingContext,
    download_policy: ChildNavigationDownloadPolicy,
    mut response_stream: Option<crate::network::ResourceInterceptionBody>,
    resource_timing_status: Option<u16>,
    network_response_extra_info: Option<moli_fetch::NetworkResponseExtraInfo>,
) -> Result<ChildDocumentLoadOutcome, String> {
    let ChildDocumentRequestSnapshot {
        mut request,
        initial_request,
        target,
        source_policy,
    } = request;
    // Reuse Fetch's redirect state machine so a later permissive policy cannot
    // restore a referrer already omitted or reduced on an earlier hop.
    for redirect in &head.redirect_chain {
        if !redirect.source.is_internal() {
            request.update_referrer_for_redirect(&redirect.from_url, &redirect.headers);
        }
    }
    let document_referrer = request
        .referrer_header_value(&head.final_url)
        .unwrap_or_default();
    let bytes = body
        .try_into_materialized_bytes()
        .map_err(|_| "child document response body should remain materialized".to_owned())?;
    let mut network = crate::protocol_types::ChildFrameDocumentNetworkSnapshot {
        phase: Default::default(),
        request_url: head
            .redirect_chain
            .first()
            .map_or(&request.url, |redirect| &redirect.from_url)
            .as_str()
            .to_owned(),
        request_method: initial_request
            .as_ref()
            .map_or_else(|| request.method.clone(), |initial| initial.method.clone()),
        request_headers: initial_request.as_ref().map_or_else(
            || request.request_headers.to_byte_strings(),
            |initial| initial.headers.clone(),
        ),
        final_url: head.final_url.as_str().to_owned(),
        status: head.status,
        response_headers: head.headers.clone(),
        encoded_data_length: bytes.len(),
        response_body: None,
        from_cache: head.from_cache,
        cache_state: head.cache_state,
        request_body: initial_request
            .as_ref()
            .and_then(|request| request.body.clone()),
        request_load_metadata: initial_request.and_then(|request| request.load_metadata),
        redirect_chain: head.redirect_chain.clone(),
        network_response_extra_info: network_response_extra_info.map(Box::new),
        network_metadata: head.network_metadata.clone(),
        preload_state: head.preload_state.clone(),
        resource_timing_body_visible: timing
            .origin
            .is_some_and(|origin| !head.url_list().has_cross_origin_url(origin)),
        resource_timing_response: timing
            .response
            .fetch_started_at()
            .map(|_| Box::new(timing.response)),
        resource_timing_allowed: timing.origin.is_some_and(|origin| {
            crate::context_bootstrap::FetchResourceTiming::timing_allowed(origin, &head)
        }),
        resource_timing_redirected: head
            .redirect_chain
            .iter()
            .any(|hop| !hop.source.is_internal()),
        resource_timing_protocol: head
            .network_metadata
            .negotiated_http_version
            .filter(|_| head.cache_state != moli_fetch::ResponseCacheState::Local),
    };
    let mut policy_container = DocumentPolicyContainer::for_navigation_response(
        &head.headers,
        &navigation_url,
        None,
        None,
        source_policy.as_ref(),
    );
    // 204/205 cannot start downloads. Required CSP is still enforced below.
    if matches!(head.status, 204 | 205) {
        if let Some(body) = response_stream.take() {
            body.cancel();
        }
    } else if moli_web_mime::response_headers_indicate_attachment_download(&head.headers) {
        if !download_policy.allows_response(&policy_container) {
            if let Some(body) = response_stream.take() {
                body.cancel();
            }
            return Ok(ChildDocumentLoadOutcome::IgnoredNavigation {
                network: Box::new(network),
                resource_timing_status: None,
            });
        }
        let body = response_stream
            .map(crate::runtime::RendererDownloadBody::Network)
            .unwrap_or_else(|| bytes.into());
        // Attachment bodies belong only to the download, not the aborted
        // Document's Network snapshot (which is never a getResponseBody source).
        return Ok(ChildDocumentLoadOutcome::Download(Box::new(
            ChildDocumentDownload {
                network,
                response: crate::runtime::RendererPendingDownloadResponse {
                    final_url: head.final_url.as_str().to_owned(),
                    status: head.status,
                    headers: head.headers,
                    body,
                },
            },
        )));
    }
    let response_body = SubresourceResponseBody::from_bytes(bytes);
    if response_stream.is_none() {
        network.response_body = Some(response_body.clone());
    }
    policy_container.document_referrer = document_referrer;
    if !target.apply_response_policy(&mut policy_container, &head.final_url, &head.headers) {
        return Ok(ChildDocumentLoadOutcome::blocked_response(
            navigation_url,
            Some(network),
            policy_container.required_content_security_policy,
        ));
    }
    if child_document_response_should_ignore_navigation(head.status, &head.headers) {
        return Ok(ChildDocumentLoadOutcome::IgnoredNavigation {
            network: Box::new(network),
            resource_timing_status,
        });
    }
    let (content_type, content, character_set, body_stream) = {
        let body_bytes = response_body
            .try_bytes()
            .map_err(|error| format!("failed to read child document response body: {error}"))?;
        let mime = navigation_response_content_type(&head.final_url, &head.headers, &body_bytes);
        if !moli_web_mime::is_supported_document_mime_type(&mime) {
            return Ok(ChildDocumentLoadOutcome::IgnoredNavigation {
                network: Box::new(network),
                resource_timing_status: None,
            });
        }
        let fallback = encoding_context.fallback_encoding(
            &navigation_url,
            Some(&mime),
            policy_container.sandbox.forces_opaque_origin,
        );
        if let Some(body) = response_stream {
            let stream = crate::types::ChildDocumentBodyStream {
                body,
                prefix: body_bytes.into_owned(),
                fallback: fallback.map(str::to_owned),
            };
            (
                Some(mime),
                crate::navigation_document::NavigationDocumentContent::Text(String::new()),
                String::new(),
                Some(Box::new(stream)),
            )
        } else {
            let (content, character_set) = decode_navigation_document_response(
                &body_bytes,
                &head.headers,
                Some(&mime),
                &navigation_url,
                fallback,
            );
            (Some(mime), content, character_set.to_owned(), None)
        }
    };
    Ok(ChildDocumentLoadOutcome::Loaded(Box::new(
        LoadedChildDocument {
            body_stream,
            cross_origin_redirect: head
                .redirect_chain
                .iter()
                .any(|redirect| !moli_url::same_origin(&redirect.from_url, &redirect.to_url)),
            response_status: Some(head.status),
            response_links: crate::response_links::DocumentResponseLinks::parse(
                &head.final_url,
                &head.headers,
            ),
            final_url: navigation_url,
            policy_container,
            content_type,
            character_set,
            content,
            document_network: Some(network),
        },
    )))
}

#[cfg(test)]
fn response_referrer_policy(headers: &[(String, Vec<u8>)]) -> Option<String> {
    response_referrer_policy_from_headers(headers)
}

fn child_document_response_should_ignore_navigation(
    status: u16,
    headers: &[(String, Vec<u8>)],
) -> bool {
    matches!(status, 204 | 205)
        || child_document_content_type_from_headers(headers)
            .is_some_and(|mime| !moli_web_mime::is_supported_document_mime_type(&mime))
}

fn child_document_final_url_with_request_fragment(
    mut final_url: url::Url,
    target_url: &url::Url,
) -> url::Url {
    if final_url.fragment().is_none() {
        final_url.set_fragment(target_url.fragment());
    }
    final_url
}

fn child_document_load_request(
    bootstrap: ChildBrowsingContextBootstrap,
) -> Option<moli_fetch::Request> {
    match bootstrap {
        ChildBrowsingContextBootstrap::Url(url) => Some(moli_fetch::Request::get_with_url(url)),
        ChildBrowsingContextBootstrap::Request(request) => moli_fetch::Request::new_bytes(
            &request.method,
            request.url.as_str(),
            None,
            request.request_headers,
        )
        .ok()
        .map(|native_request| {
            request
                .initiator
                .authorize_file_navigation(native_request.with_body(request.body))
                .with_request_origin(request.initiator.origin())
                .with_initiator_url(request.initiator.url())
                .with_subresource_request_metadata(request.initiator.request_metadata())
        }),
        ChildBrowsingContextBootstrap::AboutBlank
        | ChildBrowsingContextBootstrap::Srcdoc { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    fn referrer_redirect(
        from_url: Url,
        to_url: Url,
        policy: &str,
        source: moli_fetch::RedirectSource,
    ) -> moli_fetch::RedirectInfo {
        moli_fetch::RedirectInfo {
            source,
            from_url,
            to_url,
            status: 302,
            headers: vec![("Referrer-Policy".to_owned(), policy.as_bytes().to_vec())],
            network_extra_info_available: false,
            request_extra_info: None,
            response_extra_info: None,
            redirect_has_extra_info: false,
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            from_cache: false,
            network_metadata: Default::default(),

            dispatched_request: None,
        }
    }

    #[test]
    fn child_document_referrer_keeps_redirect_reductions_after_policy_relaxation() {
        let creator = Url::parse("https://creator.test/private?secret#fragment").unwrap();
        let start = Url::parse("https://child.test/start").unwrap();
        let middle = Url::parse("https://child.test/middle").unwrap();
        let final_url = Url::parse("https://child.test/final").unwrap();
        for source in [
            moli_fetch::RedirectSource::Network,
            moli_fetch::RedirectSource::ServiceWorker,
        ] {
            for (first_policy, expected) in
                [("no-referrer", ""), ("origin", "https://creator.test/")]
            {
                let request = moli_fetch::Request::get_with_url(start.clone())
                    .with_initiator_url(&creator)
                    .with_subresource_request_metadata(moli_fetch::SubresourceRequestMetadata {
                        referrer_policy: Some("unsafe-url".to_owned()),
                        ..Default::default()
                    });
                let outcome = child_document_load_outcome_from_response(
                    ChildDocumentRequestSnapshot {
                        initial_request: None,
                        request,
                        target: Default::default(),
                        source_policy: None,
                    },
                    moli_fetch::ResponseHead {
                        final_url: final_url.clone(),
                        status: 200,
                        status_text: None,
                        headers: vec![("Content-Type".to_owned(), b"text/html".to_vec())],
                        request_cookie_report: None,
                        request_include_credentials: false,
                        cookie_set_reports: Vec::new(),
                        redirected: true,
                        redirect_chain: vec![
                            referrer_redirect(start.clone(), middle.clone(), first_policy, source),
                            referrer_redirect(
                                middle.clone(),
                                final_url.clone(),
                                "unsafe-url",
                                source,
                            ),
                        ],
                        from_cache: false,
                        cache_state: Default::default(),
                        preload_state: Default::default(),
                        network_metadata: Default::default(),
                    },
                    moli_fetch::ResponseBody::materialized_bytes(
                        b"<!doctype html><body>child".to_vec(),
                    ),
                    final_url.clone(),
                    ChildDocumentTiming {
                        origin: None,
                        response: Default::default(),
                    },
                    &super::super::encoding::ChildDocumentEncodingContext::default(),
                    ChildNavigationDownloadPolicy {
                        source_allows: true,
                        target_allows: true,
                        bypass_response_csp: false,
                    },
                    None,
                    None,
                    None,
                )
                .unwrap();
                let ChildDocumentLoadOutcome::Loaded(document) = outcome else {
                    panic!("child should load")
                };
                assert_eq!(document.policy_container.document_referrer, expected);
            }
        }
    }

    #[test]
    fn child_document_resource_timing_filters_cross_origin_redirects_before_discarding_them() {
        let home = url::Url::parse("https://example.test/child").unwrap();
        let remote = url::Url::parse("https://other.test/child").unwrap();
        let origin = moli_url::WebOrigin::from_url(&home);
        for (final_url, hops, expected) in [
            (home.clone(), vec![], true),
            (remote.clone(), vec![], false),
            (
                home.clone(),
                vec![home.clone(), remote, home.clone()],
                false,
            ),
        ] {
            let head = moli_fetch::ResponseHead {
                final_url,
                status: 200,
                status_text: None,
                headers: vec![("Content-Encoding".to_owned(), b"gzip".to_vec())],
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: !hops.is_empty(),
                redirect_chain: hops
                    .windows(2)
                    .map(|pair| moli_fetch::RedirectInfo {
                        source: moli_fetch::RedirectSource::Network,
                        from_url: pair[0].clone(),
                        to_url: pair[1].clone(),
                        status: 302,
                        headers: Vec::new(),
                        network_extra_info_available: false,
                        request_extra_info: None,
                        response_extra_info: None,
                        redirect_has_extra_info: false,
                        request_cookie_report: None,
                        cookie_set_reports: Vec::new(),
                        from_cache: false,
                        network_metadata: Default::default(),

                        dispatched_request: None,
                    })
                    .collect(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            };
            for timing_origin in [Some(&origin), None] {
                let outcome = child_document_load_outcome_from_response(
                    ChildDocumentRequestSnapshot {
                        initial_request: None,
                        request: moli_fetch::Request::get_with_url(home.clone()),
                        target: Default::default(),
                        source_policy: None,
                    },
                    head.clone(),
                    moli_fetch::ResponseBody::materialized_bytes(b"body".to_vec()),
                    head.final_url.clone(),
                    ChildDocumentTiming {
                        origin: timing_origin,
                        response: Default::default(),
                    },
                    &super::super::encoding::ChildDocumentEncodingContext::default(),
                    ChildNavigationDownloadPolicy {
                        source_allows: true,
                        target_allows: true,
                        bypass_response_csp: false,
                    },
                    None,
                    None,
                    None,
                )
                .unwrap();
                let ChildDocumentLoadOutcome::Loaded(document) = outcome else {
                    panic!("child should load")
                };
                let network = document.document_network.unwrap();
                assert_eq!(
                    network.resource_timing_body_visible,
                    expected && timing_origin.is_some()
                );
                assert_eq!(network.response_headers, head.headers);
                assert!(
                    serde_json::to_value(&network)
                        .unwrap()
                        .get("resource_timing_body_visible")
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn child_fetch_with_retired_owner_finishes_without_starting_transport() {
        use crate::page_resource_completion::RendererPageResourceTerminal;
        use crate::page_task_queue::{
            PageTaskQueueTestHarness, RendererResourceCompletionTestHarness,
        };
        use crate::script_vm::ScriptVmDefaultWorldBootstrap;

        let _runtime = crate::JsRuntime::initialize();
        for missing_scope in [true, false] {
            let url = url::Url::parse("https://retired-owner.test/child").unwrap();
            let tasks = PageTaskQueueTestHarness::new();
            let mut completions = RendererResourceCompletionTestHarness::new();
            let dom = crate::dom::native::DomHost::from_dom(crate::dom::native::NativeDom::new(
                url.clone(),
            ));
            let mut vm = ScriptVmDefaultWorldBootstrap::standalone_from_dom_host_with_resource_completion_sender_for_test(
                dom,
                tasks.owner_attached_runtime_page_task_sender_for_test(),
                tasks.parser_boundary_sender(),
                completions.sender(),
            )
            .unwrap()
            .finish()
            .unwrap();
            vm.set_fetch_subresource_interception(
                SubresourceInterceptionClasses::for_resource_type(
                    SubresourceResourceType::Document,
                ),
            );
            let host = vm.context_host_weak_for_test().upgrade().unwrap();
            let mut host = host.borrow_mut();
            let initiating_owner = host.current_main_document_task_owner().unwrap();
            let initiating_loader = host.current_main_document_resource_loader().unwrap();
            let source_policy = host
                .document_policy_container_for_inheritance(OwnerDispatchScope::Top)
                .as_ref()
                .map(crate::runtime::RendererNavigationPolicy::capture);
            let navigation_start = (std::time::Instant::now(), std::time::SystemTime::now());
            let handle = if missing_scope {
                crate::dom::native::NativeNodeId::new(1_000_000)
            } else {
                initiating_loader.begin_detach();
                host.document_handle()
            };
            let target = ChildDocumentNavigationFetchTarget::for_test(
                handle,
                initiating_owner,
                1,
                crate::frame_owner_model::FrameRequestId(1),
            );
            let resource_loader =
                crate::network::navigation::NavigationResourceLoader::new_for_child_document(
                    initiating_loader.request_client().clone(),
                    url.clone(),
                    initiating_loader.task_runner(),
                    navigation_start,
                );
            let fetch = ChildDocumentFetch {
                response_body: None,
                initial_request: None,
                download_policy: ChildNavigationDownloadPolicy {
                    source_allows: true,
                    target_allows: true,
                    bypass_response_csp: false,
                },
                // This fixture navigates HTTPS, so it has no captured Blob resource.
                blob_resource: None,
                source_policy,
                target_snapshot: host.snapshot_child_navigation_target(handle, &url),
                timing_origin: initiating_loader.fetch_context().request_origin(),
                target,
                network_attribution: ChildDocumentLoadNetworkAttribution::new(
                    "retired-child".to_owned(),
                    None,
                    "retired-loader".to_owned(),
                ),
                network_info: None,
                redirect: None,
                request: Some(crate::network::navigation::NavigationInterception::new(
                    resource_loader.clone(),
                    moli_fetch::Request::get_with_url(url),
                )),
                reserved_service_worker_client: None,
                browser_context_runtime: host.browser_context_runtime(),
                resource_loader: resource_loader.clone(),
                completion_tx: completions.sender(),
                encoding_context: Default::default(),
            };
            assert_eq!(
                host.start_child_document_fetch(
                    handle,
                    initiating_owner,
                    &initiating_loader,
                    fetch
                ),
                None
            );
            assert_eq!(
                resource_loader.state(),
                crate::network::navigation::NavigationResourceLoaderState::Cancelled
            );
            let Some(RendererPageResourceTerminal::ChildDocumentLoad { completion }) =
                completions.pop_next_page_terminal()
            else {
                panic!("retired navigation must synchronously produce its failure terminal");
            };
            let (completed_target, _, result, _) = completion.into_application_parts();
            assert_eq!(completed_target, target);
            assert!(result.is_err());
            assert!(!completions.has_ready_completion());
        }
    }

    #[test]
    fn loaded_child_document_retains_exact_network_response_body() {
        let body_bytes = b"<!doctype html><p>child network body \xff</p>".to_vec();
        let outcome = child_document_load_outcome_from_response(
            ChildDocumentRequestSnapshot {
                initial_request: None,
                request: moli_fetch::Request::get_with_url(
                    url::Url::parse("https://example.test/child").unwrap(),
                ),
                target: Default::default(),
                source_policy: None,
            },
            moli_fetch::ResponseHead {
                status_text: None,
                final_url: url::Url::parse("https://example.test/child").unwrap(),
                status: 200,
                headers: vec![("Content-Type".to_owned(), b"text/html".to_vec())],
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            },
            moli_fetch::ResponseBody::materialized_bytes(body_bytes.clone()),
            url::Url::parse("https://example.test/child").unwrap(),
            ChildDocumentTiming {
                origin: None,
                response: Default::default(),
            },
            &super::super::encoding::ChildDocumentEncodingContext::default(),
            ChildNavigationDownloadPolicy {
                source_allows: true,
                target_allows: true,
                bypass_response_csp: false,
            },
            None,
            None,
            None,
        )
        .expect("child document response should load");
        let ChildDocumentLoadOutcome::Loaded(document) = outcome else {
            panic!("successful HTML response should load a child document");
        };
        let network = document
            .document_network
            .as_ref()
            .expect("loaded child document should retain Network metadata");
        assert_eq!(network.encoded_data_length, body_bytes.len());
        assert_eq!(
            network
                .response_body
                .as_ref()
                .expect("loaded child document should retain its response body")
                .try_bytes()
                .unwrap()
                .as_ref(),
            body_bytes
        );
    }

    #[test]
    fn child_document_final_url_preserves_request_fragment() {
        let final_url = url::Url::parse("https://example.test/frame.html").unwrap();
        let target_url = url::Url::parse("https://example.test/frame.html#target").unwrap();

        assert_eq!(
            child_document_final_url_with_request_fragment(final_url, &target_url).as_str(),
            "https://example.test/frame.html#target"
        );
    }

    #[test]
    fn child_document_final_url_keeps_response_fragment() {
        let final_url = url::Url::parse("https://example.test/frame.html#response").unwrap();
        let target_url = url::Url::parse("https://example.test/frame.html#target").unwrap();

        assert_eq!(
            child_document_final_url_with_request_fragment(final_url, &target_url).as_str(),
            "https://example.test/frame.html#response"
        );
    }

    #[test]
    fn child_document_response_referrer_policy_uses_last_valid_token() {
        let headers: Vec<(String, Vec<u8>)> = vec![(
            "Referrer-Policy".to_owned(),
            b"not-yet-standardized, no-referrer".to_vec(),
        )];

        assert_eq!(
            response_referrer_policy(&headers),
            Some("no-referrer".to_owned())
        );
    }

    #[test]
    fn child_document_response_referrer_policy_combines_header_instances() {
        let headers: Vec<(String, Vec<u8>)> = vec![
            ("Referrer-Policy".to_owned(), b"no-referrer".to_vec()),
            ("referrer-policy".to_owned(), b"future-policy".to_vec()),
        ];

        assert_eq!(
            response_referrer_policy(&headers),
            Some("no-referrer".to_owned())
        );
    }

    #[test]
    fn child_attachment_requires_source_target_and_response_download_permission() {
        for (source_allows, target_allows, response_sandbox, bypass_response_csp, allowed) in [
            (true, true, "", false, true),
            (false, true, "", false, false),
            (true, false, "", false, false),
            (true, true, "sandbox allow-scripts", false, false),
            (true, true, "sandbox allow-downloads", false, true),
            (true, true, "sandbox", true, true),
            (false, true, "sandbox", true, false),
            (true, false, "sandbox", true, false),
        ] {
            let url = url::Url::parse("https://download.test/attachment").unwrap();
            let mut headers = vec![("Content-Disposition".into(), b"attachment".to_vec())];
            if !response_sandbox.is_empty() {
                headers.push((
                    "Content-Security-Policy".into(),
                    response_sandbox.as_bytes().to_vec(),
                ));
            }
            let head = moli_fetch::ResponseHead {
                final_url: url.clone(),
                status: 200,
                status_text: None,
                headers,
                request_cookie_report: None,
                request_include_credentials: false,
                cookie_set_reports: Vec::new(),
                redirected: false,
                redirect_chain: Vec::new(),
                from_cache: false,
                cache_state: Default::default(),
                preload_state: Default::default(),
                network_metadata: Default::default(),
            };
            let body = moli_fetch::ResponseBody::materialized_bytes(Vec::new());
            let outcome = child_document_load_outcome_from_response(
                ChildDocumentRequestSnapshot {
                    initial_request: None,
                    request: moli_fetch::Request::get_with_url(url.clone()),
                    target: Default::default(),
                    source_policy: None,
                },
                head,
                body,
                url,
                ChildDocumentTiming {
                    origin: None,
                    response: Default::default(),
                },
                &super::super::encoding::ChildDocumentEncodingContext::default(),
                ChildNavigationDownloadPolicy {
                    source_allows,
                    target_allows,
                    bypass_response_csp,
                },
                None,
                None,
                None,
            )
            .unwrap();
            assert_eq!(
                matches!(outcome, ChildDocumentLoadOutcome::Download(_)),
                allowed,
                "source={source_allows} target={target_allows} response={response_sandbox} bypass={bypass_response_csp}"
            );
        }
    }

    #[test]
    fn child_document_attachment_preserves_download_bytes_without_committing() {
        let body = b"attachment\0\xff".to_vec();
        for status in [200, 204, 205] {
            let url = url::Url::parse("https://example.test/download").unwrap();
            let headers = vec![(
                "Content-Disposition".to_owned(),
                b"attachment; filename=saved.bin".to_vec(),
            )];
            let outcome = child_document_load_outcome_from_response(
                ChildDocumentRequestSnapshot {
                    initial_request: None,
                    request: moli_fetch::Request::get_with_url(url.clone()),
                    target: Default::default(),
                    source_policy: None,
                },
                moli_fetch::ResponseHead {
                    status_text: None,
                    final_url: url.clone(),
                    status,
                    headers: headers.clone(),
                    request_cookie_report: None,
                    request_include_credentials: false,
                    cookie_set_reports: Vec::new(),
                    redirected: false,
                    redirect_chain: Vec::new(),
                    from_cache: false,
                    cache_state: Default::default(),
                    preload_state: Default::default(),
                    network_metadata: Default::default(),
                },
                moli_fetch::ResponseBody::materialized_bytes(body.clone()),
                url.clone(),
                ChildDocumentTiming {
                    origin: None,
                    response: Default::default(),
                },
                &super::super::encoding::ChildDocumentEncodingContext::default(),
                ChildNavigationDownloadPolicy {
                    source_allows: true,
                    target_allows: true,
                    bypass_response_csp: false,
                },
                None,
                None,
                None,
            )
            .unwrap();
            if status == 200 {
                let ChildDocumentLoadOutcome::Download(download) = outcome else {
                    panic!("an attachment must hand off a download instead of a Document");
                };
                let ChildDocumentDownload { network, response } = *download;
                assert_eq!(response.final_url, url.as_str());
                assert_eq!(response.headers, headers);
                assert_eq!(
                    response.body,
                    crate::runtime::RendererDownloadBody::Buffered(body.clone())
                );
                assert!(
                    network.response_body.is_none(),
                    "attachment body belongs only to the download"
                );
            } else {
                assert!(
                    matches!(outcome, ChildDocumentLoadOutcome::IgnoredNavigation { .. }),
                    "204/205 must not create a download"
                );
            }
        }
    }

    #[test]
    fn child_document_response_referrer_policy_ignores_invalid_later_header() {
        let headers: Vec<(String, Vec<u8>)> = vec![
            ("Referrer-Policy".to_owned(), b"no-referrer".to_vec()),
            (
                "Referrer-Policy".to_owned(),
                b"not-yet-standardized".to_vec(),
            ),
        ];

        assert_eq!(
            response_referrer_policy(&headers),
            Some("no-referrer".to_owned())
        );
    }

    #[test]
    fn child_document_response_disposition_rejects_unhandled_download_mime() {
        for content_type in [
            "application/octet-stream",
            "application/pdf",
            "application/zip",
            "font/woff2",
        ] {
            assert!(child_document_response_should_ignore_navigation(
                200,
                &[("Content-Type".to_owned(), content_type.as_bytes().to_vec())],
            ));
        }
    }

    #[test]
    fn child_document_response_disposition_keeps_supported_documents() {
        for content_type in [
            "text/html",
            "text/plain",
            "application/xml",
            "application/json",
            "image/png",
            "video/webm",
        ] {
            assert!(!child_document_response_should_ignore_navigation(
                200,
                &[("Content-Type".to_owned(), content_type.as_bytes().to_vec())],
            ));
        }
        assert!(!child_document_response_should_ignore_navigation(200, &[]));
    }
}
