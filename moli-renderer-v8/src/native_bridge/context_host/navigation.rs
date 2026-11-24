use super::{OwnerDispatchScope, PageScriptHost};
use crate::document_runtime::DomHandle;
use crate::page_task_queue::RendererTopLevelNavigationHandoff;
use crate::runtime::{
    RendererBrowserContextRuntime, RendererDocumentLifecycleIdentity,
    RendererDocumentLifecycleJournalHandle, RendererPendingTopLevelHistoryTraversal,
    RendererRuntimeCommandCausalIdentity,
};
use crate::service_worker_runtime::{ServiceWorkerClientId, ServiceWorkerClientNavigateError};
use moli_fetch::BrowserNavigationRequestKind;
use moli_page_types::{NavigationHistoryEntrySeed, NavigationHistoryMutation};
use url::Url;

pub(crate) struct PendingReservedServiceWorkerClient {
    client_id: Option<ServiceWorkerClientId>,
    browser_context_runtime: RendererBrowserContextRuntime,
}

impl PendingReservedServiceWorkerClient {
    fn new(
        client_id: ServiceWorkerClientId,
        browser_context_runtime: RendererBrowserContextRuntime,
    ) -> Self {
        Self {
            client_id: Some(client_id),
            browser_context_runtime,
        }
    }

    pub(crate) fn release(mut self) -> ServiceWorkerClientId {
        self.client_id
            .take()
            .expect("pending reserved service worker client should release at most once")
    }
}

impl Drop for PendingReservedServiceWorkerClient {
    fn drop(&mut self) {
        if let Some(client_id) = self.client_id.take() {
            self.browser_context_runtime
                .unregister_service_worker_client(client_id);
        }
    }
}

pub(crate) struct PendingLocationNavigation {
    /// Exact producer-to-owner handoff identity for this value of the Page's
    /// unique pending top-level navigation slot.
    pub(crate) handoff: RendererTopLevelNavigationHandoff,
    /// Exact Document that requested this navigation, retained as causal
    /// metadata across a possible `document.open()` replacement. Standalone
    /// ScriptVm fixtures may not install a Page lifecycle journal; PageVm
    /// command capture treats that absence as an invariant violation rather
    /// than guessing an origin after the fact. Protocol apply authorization is
    /// established separately by the target-local Page residence.
    pub(crate) source_document: Option<RendererDocumentLifecycleIdentity>,
    /// Exact Runtime command whose synchronous V8 dispatch requested this
    /// navigation. Later tasks on the same Page do not inherit the identity.
    pub(crate) runtime_command_cause: Option<RendererRuntimeCommandCausalIdentity>,
    /// The complete browser request. URL-only callers use the GET wrapper;
    /// form POST callers retain raw bytes and their generated Content-Type.
    pub(crate) url: Url,
    pub(crate) blob_resource: Option<crate::network_host::CapturedBlobResource>,
    pub(crate) request_method: String,
    pub(crate) request_body: Option<bytes::Bytes>,
    pub(crate) request_headers: Vec<(String, String)>,
    pub(crate) browser_navigation_kind: BrowserNavigationRequestKind,
    pub(crate) from_address_bar: bool,
    pub(crate) navigation_initiator: Option<crate::runtime::RendererNavigationInitiator>,
    pub(crate) initial_document_environment:
        Option<crate::runtime::RendererCapturedDocumentEnvironment>,
    pub(crate) entry_seed: Option<NavigationHistoryEntrySeed>,
    /// Resolved history handling for requests without a prebuilt entry seed.
    pub(crate) history_mutation: Option<NavigationHistoryMutation>,
    pub(crate) about_document_state: Option<crate::runtime::RendererAboutDocumentState>,
    pub(crate) reserved_service_worker_client: Option<PendingReservedServiceWorkerClient>,
    pub(crate) service_worker_client_navigate:
        Option<crate::types::ServiceWorkerClientNavigateContinuation>,
    pub(crate) web_mcp_invocation: Option<moli_page_types::RendererWebMcpNavigation>,
}

pub(crate) enum LocationNavigationSource {
    Document {
        initiator: crate::runtime::RendererNavigationInitiator,
        initial_document_environment: Option<crate::runtime::RendererCapturedDocumentEnvironment>,
    },
    AddressBar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingLocationNavigationKind {
    JavascriptUrl,
    Document,
}

impl PendingLocationNavigation {
    pub(crate) fn kind(&self) -> PendingLocationNavigationKind {
        if self.url.scheme() == "javascript" {
            PendingLocationNavigationKind::JavascriptUrl
        } else {
            PendingLocationNavigationKind::Document
        }
    }
}

pub(crate) enum PendingTopLevelNavigation {
    Location(Box<PendingLocationNavigation>),
}

impl PageScriptHost {
    pub(crate) fn local_file_navigation_source(
        &self,
        dispatch_scope: OwnerDispatchScope,
    ) -> Option<LocationNavigationSource> {
        let loader = self.document_resource_loader_for_dispatch_scope(dispatch_scope)?;
        if !loader.request_client().has_document_file_access() {
            return None;
        }
        let context = loader.fetch_context();
        Some(LocationNavigationSource::Document {
            initiator: crate::runtime::RendererNavigationInitiator::new(
                context.document_url().clone(),
                context.request_origin(),
                None,
                self.document_policy_container_for_inheritance(dispatch_scope)?,
                true,
            ),
            initial_document_environment: None,
        })
    }

    pub(crate) fn record_session_history_update(
        &mut self,
        update: moli_page_types::SessionHistoryUpdate,
    ) {
        let Some(source_document) = self
            .root_document_lifecycle
            .as_ref()
            .map(RendererDocumentLifecycleJournalHandle::identity)
        else {
            return;
        };
        self.append_live_turn_owner_action(
            crate::runtime::RendererOwnerAction::SessionHistoryUpdate {
                source_document,
                update,
            },
        );
    }

    pub(crate) fn top_level_navigation_history(&self) -> crate::runtime::RendererNavigationHistory {
        self.top_level_navigation_history.clone()
    }

    pub(crate) fn restore_top_level_navigation_history(
        &mut self,
        source: &crate::runtime::RendererNavigationHistory,
        seed: &NavigationHistoryEntrySeed,
    ) {
        self.top_level_navigation_history = source.restore_for(seed);
        self.top_level_navigation_history
            .install_joint_history(self.session_histories.get_mut(None));
    }

    pub(in crate::native_bridge::context_host) fn child_frame_attribute_initiator_has_same_origin(
        &self,
        handle: DomHandle,
    ) -> bool {
        let source = self
            .owner_dispatch_scope_for_node(handle)
            .and_then(|owner| self.window_access_origin_for_dispatch_scope(owner));
        let target =
            self.window_access_origin_for_dispatch_scope(OwnerDispatchScope::Child(handle));
        source
            .zip(target)
            .is_some_and(|(source, target)| source.has_same_origin(&target))
    }

    pub(in crate::native_bridge) fn child_frame_attribute_navigation_is_same_document(
        &self,
        handle: DomHandle,
        destination: &Url,
    ) -> bool {
        destination.fragment().is_some()
            && self
                .child_browsing_context_current_url(handle)
                .is_some_and(|current| {
                    current[..url::Position::AfterQuery] == destination[..url::Position::AfterQuery]
                })
    }

    pub(in crate::native_bridge) fn child_frame_attribute_navigation_replaces_current_entry(
        &self,
        handle: DomHandle,
        destination: &Url,
    ) -> bool {
        let replaces_same_url = self.child_frame_attribute_initiator_has_same_origin(handle)
            && self
                .child_browsing_contexts
                .get(&handle)
                .is_some_and(|entry| {
                    let seed = entry.committed_navigation_entry_seed();
                    seed.entries.iter().any(|entry| {
                        entry.history_index == seed.current_index
                            && entry.url == destination.as_str()
                    })
                });
        self.child_current_document_is_initial_empty(handle)
            || self
                .child_browsing_context_document_handle(handle)
                .and_then(|document| self.document_is_completely_loaded(document))
                == Some(false)
            || replaces_same_url
    }

    pub(crate) fn form_navigation_history_mutation(
        &self,
        source_document: Option<DomHandle>,
        target_child: Option<DomHandle>,
        destination: &Url,
    ) -> NavigationHistoryMutation {
        self.form_navigation_history_mutation_for_scope(
            source_document,
            target_child.map_or(OwnerDispatchScope::Top, OwnerDispatchScope::Child),
            destination,
            false,
        )
    }

    pub(crate) fn form_navigation_history_mutation_for_scope(
        &self,
        source_document: Option<DomHandle>,
        target_scope: OwnerDispatchScope,
        destination: &Url,
        user_initiated: bool,
    ) -> NavigationHistoryMutation {
        let (target_document, replaces_initial) = match target_scope {
            OwnerDispatchScope::Top => (
                Some(self.document_handle()),
                self.main_document_is_initial_empty(),
            ),
            OwnerDispatchScope::Child(handle) => (
                self.frame_owner_current_child_snapshot(handle)
                    .map(|s| s.document_handle),
                self.child_current_document_is_initial_empty(handle),
            ),
            OwnerDispatchScope::LightweightPopup(id) => (
                self.lightweight_popup_document_handle(id),
                self.lightweight_popup_current_document_is_initial_empty(id),
            ),
        };
        // Form submission fixes history handling before planning the navigation.
        // Unlike Location assignment, transient activation does not change this rule.
        let replaces_loading_self = source_document.is_some()
            && source_document == target_document
            && source_document.and_then(|document| self.document_is_completely_loaded(document))
                == Some(false);
        let same_origin = source_document
            .and_then(|document| self.owner_dispatch_scope_for_node(document))
            .and_then(|source| self.window_access_origin_for_dispatch_scope(source))
            .zip(self.window_access_origin_for_dispatch_scope(target_scope))
            .is_some_and(|(source, target)| source.has_same_origin(&target));
        let replaces_same_url = target_scope != OwnerDispatchScope::Top
            && !user_initiated
            && same_origin
            && target_document
                .is_some_and(|document| self.document_url_for_handle(document) == *destination);
        if replaces_loading_self
            || replaces_initial
            || replaces_same_url
            || destination.scheme() == "javascript"
        {
            NavigationHistoryMutation::Replace
        } else {
            NavigationHistoryMutation::Push
        }
    }

    pub(crate) fn document_is_completely_loaded(
        &self,
        document_handle: crate::document_runtime::DomHandle,
    ) -> Option<bool> {
        if let Some(popup_id) = self.lightweight_popup_id_for_document_handle(document_handle) {
            return self.lightweight_popup_document_is_completely_loaded(popup_id);
        }
        let owner = if document_handle == self.document_handle() {
            self.current_main_document_task_owner()?.document_owner()
        } else {
            let child_handle =
                self.child_browsing_context_host_for_document_handle(document_handle)?;
            self.frame_owner_store
                .current_child_document_owner(child_handle)?
        };
        self.frame_owner_store
            .current_document_is_completely_loaded(owner)
    }

    /// Replace the dynamically scoped Runtime command cause and return the
    /// previous scope for exact restoration after V8 dispatch.
    ///
    /// The borrow never crosses V8 entry. Nested inspector work therefore
    /// restores its predecessor instead of leaking command identity into a
    /// later HTML task.
    pub(crate) fn replace_active_runtime_command_cause(
        &mut self,
        cause: Option<RendererRuntimeCommandCausalIdentity>,
    ) -> Option<RendererRuntimeCommandCausalIdentity> {
        std::mem::replace(&mut self.active_runtime_command_cause, cause)
    }

    pub(crate) fn replace_active_inspector_dispatch(&mut self, active: bool) -> bool {
        std::mem::replace(&mut self.active_inspector_dispatch, active)
    }

    pub(crate) fn record_pending_location_navigation(
        &mut self,
        url: Url,
        entry_seed: Option<NavigationHistoryEntrySeed>,
        about_document_state: Option<crate::runtime::RendererAboutDocumentState>,
    ) {
        self.record_pending_location_navigation_with_kind(
            url,
            entry_seed,
            BrowserNavigationRequestKind::Navigate,
            None,
            about_document_state,
        );
    }

    pub(crate) fn record_pending_location_navigation_with_kind(
        &mut self,
        url: Url,
        entry_seed: Option<NavigationHistoryEntrySeed>,
        browser_navigation_kind: BrowserNavigationRequestKind,
        source: Option<LocationNavigationSource>,
        about_document_state: Option<crate::runtime::RendererAboutDocumentState>,
    ) {
        self.record_pending_location_navigation_request(
            url,
            "GET".to_owned(),
            None,
            Vec::new(),
            entry_seed,
            browser_navigation_kind,
            source,
            about_document_state,
        );
    }

    pub(crate) fn record_pending_location_navigation_request(
        &mut self,
        url: Url,
        request_method: String,
        request_body: Option<bytes::Bytes>,
        request_headers: Vec<(String, String)>,
        entry_seed: Option<NavigationHistoryEntrySeed>,
        browser_navigation_kind: BrowserNavigationRequestKind,
        source: Option<LocationNavigationSource>,
        about_document_state: Option<crate::runtime::RendererAboutDocumentState>,
    ) {
        let default_initiator =
            if browser_navigation_kind == BrowserNavigationRequestKind::Navigate {
                self.navigation_initiator_for_owner(OwnerDispatchScope::Top)
            } else {
                None
            };
        self.cancel_planned_form_navigation_for_url(OwnerDispatchScope::Top, Some(&url));
        self.clear_pending_top_level_navigation();
        let handoff = self.top_level_navigation_handoff_tx.next_handoff();
        let reserved_service_worker_client =
            self.pending_reserved_service_worker_top_level_client_for_navigation(&url);
        let from_address_bar = matches!(source, Some(LocationNavigationSource::AddressBar));
        let (navigation_initiator, initial_document_environment) = match source {
            Some(LocationNavigationSource::Document {
                initiator,
                initial_document_environment,
            }) => (Some(initiator), initial_document_environment),
            #[cfg(feature = "molio")]
            Some(LocationNavigationSource::AddressBar) => (None, None),
            None => (default_initiator, None),
        };
        self.pending_top_level_navigation = Some(PendingTopLevelNavigation::Location(Box::new(
            PendingLocationNavigation {
                handoff,
                source_document: self
                    .root_document_lifecycle
                    .as_ref()
                    .map(RendererDocumentLifecycleJournalHandle::identity),
                runtime_command_cause: self.active_runtime_command_cause.clone(),
                blob_resource: crate::network_host::CapturedBlobResource::capture(&url),
                url,
                request_method,
                request_body,
                request_headers,
                browser_navigation_kind,
                from_address_bar,
                navigation_initiator,
                initial_document_environment,
                entry_seed,
                history_mutation: None,
                about_document_state,
                reserved_service_worker_client,
                service_worker_client_navigate: None,
                web_mcp_invocation: None,
            },
        )));
        self.handoff_ordinary_page_turn_navigation(handoff);
    }

    pub(crate) fn record_pending_service_worker_client_navigation(
        &mut self,
        url: Url,
        continuation: crate::types::ServiceWorkerClientNavigateContinuation,
    ) {
        self.clear_pending_top_level_navigation();
        let handoff = self.top_level_navigation_handoff_tx.next_handoff();
        let reserved_service_worker_client =
            self.pending_reserved_service_worker_top_level_client_for_navigation(&url);
        self.pending_top_level_navigation = Some(PendingTopLevelNavigation::Location(Box::new(
            PendingLocationNavigation {
                handoff,
                source_document: self
                    .root_document_lifecycle
                    .as_ref()
                    .map(RendererDocumentLifecycleJournalHandle::identity),
                runtime_command_cause: None,
                blob_resource: crate::network_host::CapturedBlobResource::capture(&url),
                url,
                request_method: "GET".to_owned(),
                request_body: None,
                request_headers: Vec::new(),
                browser_navigation_kind: BrowserNavigationRequestKind::Navigate,
                from_address_bar: false,
                navigation_initiator: None,
                initial_document_environment: None,
                entry_seed: None,
                history_mutation: None,
                about_document_state: None,
                reserved_service_worker_client,
                service_worker_client_navigate: Some(continuation),
                web_mcp_invocation: None,
            },
        )));
        self.handoff_ordinary_page_turn_navigation(handoff);
    }

    pub(crate) fn set_pending_location_navigation_history(
        &mut self,
        mutation: NavigationHistoryMutation,
    ) {
        if let Some(PendingTopLevelNavigation::Location(pending)) =
            self.pending_top_level_navigation.as_mut()
        {
            pending.history_mutation = Some(mutation);
        }
    }

    pub(crate) fn has_pending_location_navigation(&self) -> bool {
        matches!(
            self.pending_top_level_navigation.as_ref(),
            Some(PendingTopLevelNavigation::Location(_))
        )
    }

    pub(crate) fn bind_pending_web_mcp_navigation(
        &mut self,
        id: moli_page_types::RendererWebMcpNavigation,
    ) -> bool {
        let Some(PendingTopLevelNavigation::Location(pending)) =
            self.pending_top_level_navigation.as_mut()
        else {
            return false;
        };
        if pending.kind() != PendingLocationNavigationKind::Document {
            return false;
        }
        pending.web_mcp_invocation = Some(id);
        true
    }

    pub(crate) fn pending_location_navigation_source_document(
        &self,
    ) -> Option<crate::runtime::RendererDocumentLifecycleIdentity> {
        match self.pending_top_level_navigation.as_ref()? {
            PendingTopLevelNavigation::Location(pending) => pending.source_document,
        }
    }

    pub(crate) fn pending_location_navigation_kind(&self) -> Option<PendingLocationNavigationKind> {
        match self.pending_top_level_navigation.as_ref()? {
            PendingTopLevelNavigation::Location(pending) => Some(pending.kind()),
        }
    }

    pub(crate) fn pending_location_navigation_runtime_command_cause(
        &self,
    ) -> Option<RendererRuntimeCommandCausalIdentity> {
        let Some(PendingTopLevelNavigation::Location(pending)) =
            self.pending_top_level_navigation.as_ref()
        else {
            return None;
        };
        pending.runtime_command_cause.clone()
    }

    pub(crate) fn pending_location_navigation_handoff(
        &self,
    ) -> Option<RendererTopLevelNavigationHandoff> {
        let Some(PendingTopLevelNavigation::Location(pending)) =
            self.pending_top_level_navigation.as_ref()
        else {
            return None;
        };
        Some(pending.handoff)
    }

    pub(crate) fn pending_location_navigation_can_load_in_background(&self) -> bool {
        matches!(
            self.pending_top_level_navigation.as_ref(),
            Some(PendingTopLevelNavigation::Location(pending))
                if matches!(pending.url.scheme(), "http" | "https")
                    && pending.service_worker_client_navigate.is_none()
                    && pending.web_mcp_invocation.is_none()
        )
    }

    pub(crate) fn take_pending_location_navigation(&mut self) -> Option<PendingLocationNavigation> {
        if !self.has_pending_location_navigation() {
            return None;
        }
        let Some(PendingTopLevelNavigation::Location(pending)) =
            self.pending_top_level_navigation.take()
        else {
            unreachable!("pending top-level navigation kind changed without an intervening call");
        };
        Some(*pending)
    }

    pub(crate) fn take_pending_location_navigation_of_kind(
        &mut self,
        expected: PendingLocationNavigationKind,
    ) -> Option<PendingLocationNavigation> {
        if self.pending_location_navigation_kind() != Some(expected) {
            return None;
        }
        self.take_pending_location_navigation()
    }

    pub(crate) fn clear_pending_location_navigation(&mut self) {
        if self.has_pending_location_navigation() {
            self.clear_pending_top_level_navigation();
        }
    }

    pub(crate) fn cancel_pending_location_navigation(&mut self) {
        if let Some(window) = self.auxiliary_window() {
            window.cancel_pending_navigation();
        }
        self.clear_pending_location_navigation();
        // A request already handed to the browser no longer occupies the
        // renderer's pending slot. Cancel through the same ordered owner
        // channel, retaining the Document that authorized this action.
        if let Some(source_document) = self
            .root_document_lifecycle
            .as_ref()
            .map(RendererDocumentLifecycleJournalHandle::identity)
        {
            self.append_live_turn_owner_action(
                crate::runtime::RendererOwnerAction::StopTopLevelLocationNavigation {
                    source_document,
                },
            );
        }
    }

    pub(crate) fn record_pending_top_level_history_traversal(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        delta: i64,
        beforeunload_checked: bool,
    ) -> bool {
        let has_output = self.command_turn_output.is_some() || self.output_journal.is_some();
        let mut traversal =
            RendererPendingTopLevelHistoryTraversal::new(delta, beforeunload_checked);
        if has_output {
            let Some(completion) = self.queue_top_level_history_handoff_completion(scope) else {
                return false;
            };
            traversal = traversal.with_completion(completion);
        }
        // An unresolved browser fallback can be out of range. It must not
        // discard a Location request before the browser selects a target.
        if beforeunload_checked {
            self.clear_pending_top_level_navigation();
        }
        if has_output {
            assert!(self.append_live_turn_owner_action(
                crate::runtime::RendererOwnerAction::TopLevelHistoryTraversal(traversal),
            ));
            return true;
        }
        #[cfg(test)]
        {
            self.recorded_top_level_history_traversal = Some(traversal);
            true
        }
        #[cfg(not(test))]
        panic!("a production history traversal must have a concrete renderer output sink");
    }

    #[cfg(test)]
    pub(crate) fn take_pending_top_level_history_traversal(
        &mut self,
    ) -> Option<RendererPendingTopLevelHistoryTraversal> {
        self.recorded_top_level_history_traversal.take()
    }

    pub(crate) fn clear_pending_top_level_navigation(&mut self) {
        let pending = self.pending_top_level_navigation.take();
        let Some(PendingTopLevelNavigation::Location(pending)) = pending else {
            return;
        };
        let pending = *pending;
        if let Some(id) = pending.web_mcp_invocation {
            crate::context_bootstrap::web_mcp::fail_navigation(self, id);
        }
        let Some(continuation) = pending.service_worker_client_navigate else {
            return;
        };
        self.browser_context_runtime
            .service_worker_runtime()
            .enqueue_client_navigate_completed(
                crate::types::ServiceWorkerClientNavigateCompletion {
                    request_id: continuation.request_id,
                    source_version_id: continuation.source_version_id,
                    source_run: continuation.source_run,
                    result: Err(ServiceWorkerClientNavigateError::type_error(
                        "The navigation was canceled.",
                    )),
                },
            );
    }

    fn pending_reserved_service_worker_top_level_client_for_navigation(
        &mut self,
        url: &Url,
    ) -> Option<PendingReservedServiceWorkerClient> {
        self.register_reserved_service_worker_top_level_client_for_navigation(url)
            .map(|client_id| {
                PendingReservedServiceWorkerClient::new(
                    client_id,
                    self.browser_context_runtime.clone(),
                )
            })
    }

    pub(crate) fn record_same_document_navigation(&mut self, url: &Url, navigation_type: &str) {
        let Some(source_document) = self
            .root_document_lifecycle
            .as_ref()
            .map(RendererDocumentLifecycleJournalHandle::identity)
        else {
            // Standalone ScriptVm fixtures intentionally have no Page
            // lifecycle owner. Their History/Location mutation still applies,
            // but they cannot publish a Page-scoped protocol handoff without
            // inventing a Document identity.
            tracing::debug!(
                url = url.as_str(),
                navigation_type,
                "same-document navigation has no Page lifecycle owner for protocol publication"
            );
            return;
        };
        let navigation = crate::runtime::RendererDocumentSourcedSameDocumentNavigation::new(
            source_document,
            crate::runtime::RendererPendingSameDocumentNavigation {
                url: url.to_string(),
                navigation_type: navigation_type.to_owned(),
            },
        );
        if !self.append_live_turn_owner_action(
            crate::runtime::RendererOwnerAction::SameDocumentNavigation(navigation),
        ) {
            // Standalone ScriptVm fixtures deliberately have no renderer
            // output stream. The history mutation is already complete; there
            // is no protocol owner to notify and no compatibility queue to
            // populate. Production Page turns always have either a command
            // recorder or their Page journal.
            tracing::debug!(
                url = url.as_str(),
                navigation_type,
                "same-document navigation has no renderer output sink"
            );
        }
    }
}
