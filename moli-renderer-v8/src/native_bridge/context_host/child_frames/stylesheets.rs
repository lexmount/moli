use super::PageScriptHost;
use crate::{
    context_bootstrap::{ResourcePerformanceEntry, record_resource_performance_entry},
    document_runtime::{ConnectedLoadOperation, ConnectedStyleImportRoot, DomHandle},
    document_script_scheduler::{
        FrameDocumentStylesheetAdmission, FrameDocumentStylesheetCompletion,
        FrameDocumentStylesheetFetch,
    },
    dom::{
        NodeId,
        native::{DomStylesheetOwnerChange, DomStylesheetOwnerChangeKind},
    },
    frame_owner_model::{FrameDocumentOwner, FrameDocumentTaskOwner},
    native_bridge::{OwnerDispatchScope, WindowExecutionContextOwner},
    stylesheet_blocking::{
        DocumentBlockingStylesheetSignature, DocumentOwnedStylesheetDiscoveryInput,
        RendererStylesheetFetcher, StylesheetFetcher,
    },
    types::ChildBlockingStylesheetLoadCompletion,
};
use futures_util::future::Either;
use std::sync::{Arc, atomic::Ordering};

impl PageScriptHost {
    pub(crate) fn subscribe_connected_child_stylesheet_import(
        &mut self,
        document: DomHandle,
        root: &ConnectedStyleImportRoot,
        operation: &Arc<ConnectedLoadOperation>,
    ) -> bool {
        let Some(owner) = self
            .child_browsing_context_host_for_document_handle(document)
            .and_then(|child| self.current_child_document_task_owner(child))
        else {
            return false;
        };
        self.frame_document_stylesheets
            .subscribe_connected_import_load(owner.document_owner(), root, operation)
    }

    pub(crate) fn subscribe_connected_child_stylesheet_link(
        &mut self,
        document: DomHandle,
        node_id: NodeId,
        signature: &DocumentBlockingStylesheetSignature,
        operation: &Arc<ConnectedLoadOperation>,
    ) -> Option<Arc<ConnectedLoadOperation>> {
        let child = self.child_browsing_context_host_for_document_handle(document)?;
        let owner = self.current_child_document_task_owner(child)?;
        self.frame_document_stylesheets
            .subscribe_connected_link_load(owner.document_owner(), node_id, signature, operation)
    }

    pub(in crate::native_bridge::context_host) fn cancel_connected_child_stylesheet_loads(
        &mut self,
        operations: Vec<Arc<ConnectedLoadOperation>>,
    ) {
        for operation in operations {
            if let Some(binding) = self.cancel_pending_connected_stylesheet_load(&operation) {
                self.settle_main_style_load_event(binding);
            }
        }
    }

    pub(in crate::native_bridge::context_host) fn revoke_changed_child_parser_stylesheets(
        &mut self,
        changes: &[DomStylesheetOwnerChange],
    ) -> (Vec<DomHandle>, Vec<FrameDocumentOwner>) {
        let mut owners = Vec::new();
        let mut affected_documents = Vec::new();
        let mut revoked_loads = Vec::new();
        for change in changes {
            let owner = change.owner();
            if let DomStylesheetOwnerChangeKind::Attribute {
                namespace,
                local_name,
            } = change.kind()
                && (namespace.is_some()
                    || !crate::document_runtime::attribute_reprocesses_connected_stylesheet(
                        local_name,
                        self.dom_host().is_inline_style_sheet_owner(owner),
                    ))
            {
                continue;
            }
            if !owners.contains(&owner) {
                owners.push(owner);
                affected_documents.extend(
                    self.frame_document_stylesheets
                        .invalidate_owner(NodeId::new(owner.index()), &mut revoked_loads),
                );
            }
        }
        self.cancel_connected_child_stylesheet_loads(revoked_loads);
        (owners, affected_documents)
    }

    pub(in crate::native_bridge::context_host) fn queue_child_parsers_after_stylesheet_changes(
        &mut self,
        mut affected_documents: Vec<FrameDocumentOwner>,
    ) {
        affected_documents.sort_unstable();
        affected_documents.dedup();
        for owner in affected_documents {
            self.queue_child_parser_after_stylesheet_change(owner);
        }
    }

    pub(in crate::native_bridge::context_host) fn accept_child_parser_stylesheet_inputs(
        &mut self,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
        inputs: Vec<DocumentOwnedStylesheetDiscoveryInput>,
    ) -> usize {
        if inputs.is_empty()
            || !self
                .frame_owner_store
                .child_document_task_owner_is_current(child_handle, owner)
        {
            return 0;
        }
        let document_url = self
            .frame_owner_current_child_snapshot(child_handle)
            .map(|snapshot| snapshot.document_url)
            .unwrap_or_else(|| self.document_url().clone());
        let fetcher = self
            .document_resource_loader_for_owner(owner)
            .map(|loader| {
                let client_id = self.service_worker_client_id_for_subresource_owner(
                    crate::native_bridge::context_host::OwnerDispatchScope::Child(child_handle),
                );
                let service_worker =
                    loader.service_worker_context(self.browser_context_runtime.clone(), client_id);
                RendererStylesheetFetcher::new(loader, Some(service_worker)).with_quirks_mode(
                    self.child_browsing_context_document_handle(child_handle)
                        .and_then(|document| self.dom_host().node(document))
                        .and_then(crate::dom::native::Node::as_document)
                        .map(|document| document.quirks_mode())
                        .unwrap_or(style::context::QuirksMode::NoQuirks),
                )
            });
        let mut accepted = 0;
        for input in inputs {
            if self.stylesheet_owner_is_csp_blocked(DomHandle::new(input.node_id().index())) {
                continue;
            }
            let signature = input.signature().clone();
            let import_root = if matches!(
                signature,
                DocumentBlockingStylesheetSignature::ParserCreatedStyleImport { .. }
            ) {
                let style_owner = DomHandle::new(input.node_id().index());
                self.install_owner_live_stylesheet(style_owner);
                self.owner_live_stylesheet(style_owner).map(|stylesheet| {
                    crate::document_runtime::ConnectedStyleImportRoot::new(
                        style_owner,
                        &stylesheet,
                        None,
                    )
                })
            } else {
                None
            };
            let stylesheet_store = &mut self.frame_document_stylesheets;
            let frame_owner_store = &mut self.frame_owner_store;
            let fetch =
                match stylesheet_store.discover(owner.document_owner(), &input, import_root, || {
                    frame_owner_store
                        .acquire_current_child_blocking_stylesheet_load_delay(child_handle, owner)
                }) {
                    FrameDocumentStylesheetAdmission::Start(fetch) => fetch,
                    FrameDocumentStylesheetAdmission::Joined => continue,
                };
            accepted += 1;
            let Some(fetcher) = fetcher.clone().and_then(|fetcher| {
                self.stylesheet_fetch_csp_context_for_owner(
                    crate::native_bridge::OwnerDispatchScope::Child(child_handle),
                )
                .map(|context| fetcher.with_csp_context(context))
            }) else {
                let load_delay_token = fetch.token;
                self.frame_document_stylesheets
                    .take_completion(owner.document_owner(), &signature, load_delay_token)
                    .expect("accepted child stylesheet must own a load-delay token");
                let released = self
                    .frame_owner_store
                    .release_blocking_stylesheet_load_delay(owner, load_delay_token);
                debug_assert!(
                    released,
                    "current child stylesheet failure must release its exact load-delay token"
                );
                tracing::warn!(
                    child_handle = ?child_handle,
                    owner = ?owner,
                    signature = ?signature,
                    ?load_delay_token,
                    "child parser stylesheet has no installed loader; recording typed failure"
                );
                continue;
            };
            self.spawn_child_parser_stylesheet_fetch(
                child_handle,
                owner,
                document_url.clone(),
                signature,
                fetch,
                fetcher,
            );
        }
        accepted
    }

    fn spawn_child_parser_stylesheet_fetch(
        &self,
        child_handle: DomHandle,
        owner: FrameDocumentTaskOwner,
        document_url: url::Url,
        signature: DocumentBlockingStylesheetSignature,
        fetch: FrameDocumentStylesheetFetch,
        fetcher: RendererStylesheetFetcher,
    ) {
        let completion_tx = self.resource_completion_tx.clone();
        let resource_loader = self
            .document_resource_loader_for_owner(owner)
            .expect("accepted child stylesheet requires its Document authority");
        // Prepare requests before yielding to the parser, so a later meta does
        // not retroactively constrain an already admitted link or inline import.
        let csp_context = fetcher.csp_context().cloned();
        let fetch_document_url = document_url.clone();
        let graph = match &signature {
            DocumentBlockingStylesheetSignature::Link { url, options } => {
                let started = moli_time::unix_epoch_millis();
                let request_url = url.clone();
                let root_fetch = fetcher.fetch_stylesheet_resource(
                    document_url.clone(),
                    url.clone(),
                    options.clone(),
                );
                Either::Left(async move {
                    crate::document_runtime::fetch_complete_stylesheet_import_graph_from_root(
                        fetcher,
                        fetch_document_url,
                        crate::stylesheet_blocking::StylesheetImportNetworkResult::new(
                            request_url,
                            started,
                            root_fetch.await,
                        ),
                    )
                    .await
                })
            }
            DocumentBlockingStylesheetSignature::ParserCreatedStyleImport { urls } => {
                Either::Right(
                    crate::document_runtime::fetch_complete_stylesheet_import_graph(
                        fetcher,
                        fetch_document_url,
                        urls.clone(),
                    ),
                )
            }
        };
        resource_loader.spawn_resource_task(async move {
            let graph = graph.await;
            fetch.finished.store(true, Ordering::Release);
            let _ = completion_tx.send_child_blocking_stylesheet(
                ChildBlockingStylesheetLoadCompletion {
                    child_handle,
                    owner,
                    signature,
                    load_delay_token: fetch.token,
                    graph: std::sync::Arc::new(graph),
                    csp_violations: csp_context
                        .map_or_else(Vec::new, |context| context.take_violations()),
                },
            );
        });
    }

    pub(crate) fn apply_child_blocking_stylesheet_load_completion(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        completion: ChildBlockingStylesheetLoadCompletion,
    ) {
        if !self
            .frame_owner_store
            .child_document_task_owner_is_current(completion.child_handle, completion.owner)
        {
            tracing::debug!(
                child_handle = ?completion.child_handle,
                owner = ?completion.owner,
                signature = ?completion.signature,
                "dropping child parser stylesheet terminal for stale document owner"
            );
            return;
        }
        let successful = completion.graph.successful();
        let Some(subscribers) = self.frame_document_stylesheets.take_completion(
            completion.owner.document_owner(),
            &completion.signature,
            completion.load_delay_token,
        ) else {
            tracing::debug!(
                child_handle = ?completion.child_handle,
                owner = ?completion.owner,
                signature = ?completion.signature,
                "dropping duplicate or unowned child parser stylesheet terminal"
            );
            return;
        };
        let load_delay_token = subscribers.load_delay_token;
        self.record_child_parser_stylesheet_resource_timing(scope, &completion);
        if let Some((root_owner, target)) = self.current_main_document_task_owner().zip(
            self.current_window_document_task_target_for_dispatch_scope(
                crate::native_bridge::OwnerDispatchScope::Child(completion.child_handle),
            ),
        ) {
            for violation in &completion.csp_violations {
                // Use the existing Page task path: no JavaScript may run while
                // this completion is still installing CSSOM and releasing blockers.
                unsafe { &mut *self.document_runtime }
                    .enqueue_content_security_policy_violation_event_task(
                        crate::page_task_queue::ContentSecurityPolicyViolationEventTask::for_window(
                            root_owner,
                            target,
                            violation.clone(),
                        ),
                    );
            }
        }
        self.install_child_parser_stylesheet_result(&completion, subscribers);
        let mut stylesheet_subresources = Vec::new();
        let optional_resource_fetch_mask = self
            .document_resource_loader_for_owner(completion.owner)
            .map_or(
                crate::protocol_types::OptionalResourceFetchMask::NONE,
                |loader| loader.request_client().optional_resource_fetch_mask(),
            );
        for network_result in completion.graph.network_results() {
            let terminal = network_result.terminal();
            if terminal.failed_integrity() {
                // Settle the failed load below without creating an owner sheet.
                continue;
            }
            // Ordinary resource failures still create an empty owner sheet.
            let ready_response = terminal.ready_response();
            let Some(response) = ready_response else {
                // A failed terminal exposes no response body to CSS parsing and
                // cannot admit stylesheet-dependent resource requests.
                continue;
            };
            for resource in crate::css_resource_urls::stylesheet_load_blocking_font_resources(
                response.body_text(),
                &response.final_url,
                optional_resource_fetch_mask,
            ) {
                let Some(binding) = self.accept_current_child_stylesheet_subresource_load_delay(
                    completion.child_handle,
                    completion.owner,
                ) else {
                    tracing::debug!(
                        child_handle = ?completion.child_handle,
                        owner = ?completion.owner,
                        url = ?resource.request_url(),
                        kind = ?resource.kind(),
                        "skipping stylesheet subresource for stale child document owner"
                    );
                    continue;
                };
                stylesheet_subresources.push((binding, resource));
            }
        }
        let released = self
            .frame_owner_store
            .release_blocking_stylesheet_load_delay(completion.owner, load_delay_token);
        debug_assert!(
            released,
            "current child stylesheet terminal must release its exact load-delay token"
        );
        if !released {
            tracing::error!(
                child_handle = ?completion.child_handle,
                owner = ?completion.owner,
                signature = ?completion.signature,
                ?load_delay_token,
                "child stylesheet terminal could not release its document load-delay token"
            );
            return;
        }
        crate::document_runtime::DocumentRuntime::start_stylesheet_subresource_fetches_in_current_scope(
            scope,
            self,
            stylesheet_subresources,
        );
        tracing::debug!(
            child_handle = ?completion.child_handle,
            owner = ?completion.owner,
            signature = ?completion.signature,
            successful,
            ?load_delay_token,
            "installed child stylesheet and bound its load-blocking subresources"
        );

        if self.resume_child_parser_after_stylesheet_release(
            scope,
            completion.child_handle,
            completion.owner.document_owner(),
        ) {
            return;
        }

        if self.requeue_child_scripts_after_stylesheets(completion.owner.document_owner())
            || self.queue_current_child_parser_blocking_script_if_ready(completion.child_handle)
        {
            return;
        }
        if self.queue_next_child_parser_deferred_script_if_ready(
            completion.child_handle,
            completion.owner,
        ) {
            return;
        }
        if self.queue_child_document_domcontentloaded_if_ready(
            completion.child_handle,
            completion.owner,
        ) {
            return;
        }
        if self.queue_child_document_complete_lifecycle_if_ready(completion.child_handle) {
            tracing::debug!(
                child_handle = ?completion.child_handle,
                owner = ?completion.owner,
                signature = ?completion.signature,
                "queued stable child lifecycle task after document-owned stylesheet terminal"
            );
            return;
        }
        tracing::debug!(
            child_handle = ?completion.child_handle,
            owner = ?completion.owner,
            signature = ?completion.signature,
            successful,
            "child parser stylesheet terminal applied without an immediately runnable script head"
        );
    }

    pub(in crate::native_bridge::context_host) fn child_parser_stylesheet_pause_is_ready(
        &self,
        owner: FrameDocumentOwner,
    ) -> bool {
        self.child_document_parsers
            .is_suspended_on_parser_created_stylesheet(owner)
            && !self.frame_document_stylesheets.has_pending(owner)
    }

    pub(in crate::native_bridge::context_host) fn resume_child_parser_after_stylesheet_release(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
        owner: FrameDocumentOwner,
    ) -> bool {
        if !self.child_parser_stylesheet_pause_is_ready(owner) {
            return false;
        }
        let resume =
            self.resume_live_child_document_parser_after_blocker(scope, child_handle, owner);
        let resumed = resume.parser_was_resumed();
        if let Some(work) = resume.into_scheduler_work() {
            self.push_child_document_script_ready_input(work);
        }
        resumed
    }

    // Install only for this in-flight request's remaining subscribers.
    fn install_child_parser_stylesheet_result(
        &mut self,
        completion: &ChildBlockingStylesheetLoadCompletion,
        mut load: FrameDocumentStylesheetCompletion,
    ) {
        let mut successful = completion.graph.successful();
        if let DocumentBlockingStylesheetSignature::Link { url, .. } = &completion.signature {
            let resource = completion.graph.network_results().iter().find(|result| {
                result.request_url() == url && !result.terminal().failed_integrity()
            });
            successful &= resource.is_some();
            if let Some(result) = resource {
                let terminal = result.terminal();
                let text = terminal
                    .ready_response()
                    .map_or("", |response| response.body_text());
                let base_url = match terminal.physical() {
                    crate::stylesheet_blocking::StylesheetPhysicalOutcome::Response(response) => {
                        response.final_url.clone()
                    }
                    crate::stylesheet_blocking::StylesheetPhysicalOutcome::NetworkError(_) => {
                        result.request_url().clone()
                    }
                };
                for (node_id, subscriber) in &mut load.subscribers {
                    let owner = DomHandle::new(node_id.index());
                    let Some(prepared) = self.prepare_linked_stylesheet_resource(
                        owner,
                        text,
                        base_url.clone(),
                        result.request_url().clone(),
                        terminal.origin_clean().unwrap_or(false),
                        result.parsed_stylesheet(),
                    ) else {
                        continue;
                    };
                    let has_import_rules = prepared.has_import_rules();
                    self.install_linked_stylesheet(
                        crate::document_runtime::InstallLinkedStylesheet::from_prepared(
                            owner,
                            result.request_url().clone(),
                            prepared,
                        ),
                    );
                    if has_import_rules && let Some(sheet) = self.linked_live_stylesheet(owner) {
                        subscriber.import_root = Some(ConnectedStyleImportRoot::new(
                            owner,
                            &sheet,
                            Some(result.request_url().clone()),
                        ));
                    }
                }
            }
        }
        let mut responses = None;
        for subscriber in load.subscribers.into_values() {
            let installed = subscriber.import_root.and_then(|root| {
                let responses = responses.get_or_insert_with(|| {
                    crate::document_runtime::live_stylesheet_import_responses(&completion.graph)
                });
                self.install_and_refresh_live_stylesheet_import_graph(root, responses)
            });
            if let Some(operation) = subscriber.connected_load {
                self.complete_connected_stylesheet_load(
                    &operation,
                    successful && installed.unwrap_or(true),
                );
            }
        }
    }

    fn record_child_parser_stylesheet_resource_timing(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        completion: &ChildBlockingStylesheetLoadCompletion,
    ) {
        let entries = completion.graph.network_results().iter().map(|result| {
            let url = result.request_url();
            let initiator_type = match completion.request_initiator_type(url) {
                crate::types::SubresourceRequestInitiatorType::Css => "css",
                _ => "link",
            };
            ResourcePerformanceEntry::from_network_result(
                url.as_str(),
                initiator_type,
                Some(result.start_unix_millis()),
                &result.terminal().physical().as_result(),
            )
        });
        let dispatch_scope = OwnerDispatchScope::Child(completion.child_handle);
        let execution_owner = WindowExecutionContextOwner::Frame(completion.owner.local_window_id);
        if let Some((_, context)) =
            self.window_execution_context(scope, execution_owner, dispatch_scope)
        {
            let scope = &mut v8::ContextScope::new(scope, context);
            for entry in entries {
                record_resource_performance_entry(scope, entry);
            }
        } else if let Some(child) = self
            .child_browsing_contexts
            .get_mut(&completion.child_handle)
        {
            child.pending_stylesheet_resource_timing.extend(entries);
        }
    }

    pub(in crate::native_bridge::context_host) fn publish_pending_child_stylesheet_resource_timing(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        child_handle: DomHandle,
    ) {
        let Some(child) = self.child_browsing_contexts.get_mut(&child_handle) else {
            return;
        };
        for entry in std::mem::take(&mut child.pending_stylesheet_resource_timing) {
            record_resource_performance_entry(scope, entry);
        }
    }
}
