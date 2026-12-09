//! Publication of completed stylesheet work on the owning Document.

use super::{
    DocumentRuntime, PageScriptHost, StylesheetLinkClientTerminal,
    blocking_import_graph::{ReadyStyleImportGraph, ReadyStyleImportGraphSource},
};
use crate::{
    context_bootstrap::{
        ResourcePerformanceEntry, ResourceTimingInitiator, record_resource_performance_entry,
    },
    document_runtime::{ConnectedLoadNetworkResult, ConnectedStyleImportRoot},
    live_stylesheet::LiveStylesheetImportResponse,
    native_bridge::OwnerDispatchScope,
    protocol_types::OptionalResourceFetchMask,
    stylesheet_blocking::DocumentBlockingStylesheetSignature,
    types::SubresourceResourceType,
};
use std::collections::HashSet;

pub(crate) struct ReadyStylesheetPublication {
    network_results: Vec<ConnectedLoadNetworkResult>,
    client_terminals: Vec<StylesheetLinkClientTerminal>,
    ready_import_graphs: Vec<ReadyStyleImportGraph>,
}

impl ReadyStylesheetPublication {
    fn is_empty(&self) -> bool {
        self.network_results.is_empty()
            && self.client_terminals.is_empty()
            && self.ready_import_graphs.is_empty()
    }
}

impl ConnectedLoadNetworkResult {
    fn take_resource_performance_entry(&mut self) -> Option<ResourcePerformanceEntry> {
        if self.skip_resource_timing {
            return None;
        }
        let has_connected_link_timing = self.resource_timing.is_some();
        let mut entry = self
            .resource_timing
            .take()
            .map(|entry| *entry)
            .unwrap_or_else(|| {
                ResourcePerformanceEntry::from_network_result(
                    self.request_url.as_str(),
                    self.resource_timing_initiator_type,
                    self.start_monotonic_millis,
                    &self.result,
                )
            });
        if let Some(fetch) = &self.stylesheet_fetch {
            entry.track_render_blocking(fetch.render_blocking_timing());
        } else if self.render_blocking {
            entry.mark_render_blocking();
        }
        if !has_connected_link_timing
            && let (Some(fetch), Ok(response)) = (&self.stylesheet_fetch, &self.result)
        {
            if let Some(end) = fetch.end_monotonic_millis() {
                entry.set_response_end_monotonic_millis(end);
            }
            if !fetch
                .terminal()
                .is_some_and(|terminal| terminal.from_service_worker())
            {
                let source = fetch
                    .resource_timing_initiator_url()
                    .unwrap_or(fetch.document_url().as_str());
                ResourceTimingInitiator::from_captured_url(source.to_owned()).apply(
                    &mut entry,
                    &response.head(),
                    self.origin_clean,
                );
            }
        }
        Some(entry)
    }
}

impl DocumentRuntime {
    pub(crate) fn publish_stylesheet_preload_results_before_main_world(
        &mut self,
        host: &mut PageScriptHost,
        publication: &mut ReadyStylesheetPublication,
        network_owner: Option<crate::frame_owner_model::FrameDocumentTaskOwner>,
    ) -> bool {
        // Preload clients have already queued their native load/error tasks.
        publication
            .client_terminals
            .retain(|client| client.load().installs_stylesheet());
        if network_owner.is_some()
            && host.current_main_document_task_owner() == network_owner
            && let Some(target) =
                host.current_window_document_task_target_for_dispatch_scope(OwnerDispatchScope::Top)
        {
            // Physical stylesheet results with a fetch have separate clients
            // for CSSOM installation. These observations can be published
            // before the Window needs its first realm.
            for mut result in publication.network_results.extract_if(.., |result| {
                result.parsed_stylesheet.is_none()
                    && (result.resource_type != SubresourceResourceType::Stylesheet
                        || result.stylesheet_fetch.is_some())
            }) {
                if let Some(entry) = result.take_resource_performance_entry() {
                    #[cfg(test)]
                    let name = entry.name().to_owned();
                    host.queue_document_resource_timing(target, entry);
                    #[cfg(test)]
                    self.notify_stylesheet_timing_for_test(&name);
                }
            }
        }
        publication.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn observe_stylesheet_timing_for_test(
        &mut self,
        url: String,
        completed: tokio::sync::oneshot::Sender<()>,
    ) {
        self.stylesheet_lifecycle
            .timing_observers
            .push((url, completed));
    }

    #[cfg(test)]
    fn notify_stylesheet_timing_for_test(&mut self, name: &str) {
        for (_, completed) in self
            .stylesheet_lifecycle
            .timing_observers
            .extract_if(.., |(url, _)| url == name)
        {
            let _ = completed.send(());
        }
    }

    /// Advance the stylesheet completion source and collect results already
    /// admitted to this Document. Page Networking tasks keep their own
    /// selection boundary.
    pub(crate) fn take_ready_stylesheet_publication(
        &mut self,
    ) -> Option<ReadyStylesheetPublication> {
        self.drain_blocking_stylesheet_completions();
        let network_results = self.take_ready_stylesheet_network_results();
        let client_terminals = self.take_ready_stylesheet_link_client_terminals();
        let ready_import_graphs = self.take_ready_style_import_graphs();
        let publication = ReadyStylesheetPublication {
            network_results,
            client_terminals,
            ready_import_graphs,
        };
        (!publication.is_empty()).then_some(publication)
    }

    pub(crate) fn publish_ready_stylesheet_results_in_current_scope(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) {
        if let Some(publication) = self.take_ready_stylesheet_publication() {
            self.publish_stylesheet_results_in_current_scope(scope, host_ptr, None, publication);
        }
    }

    pub(crate) fn prepare_parser_stylesheet_gate_in_current_scope(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        signatures: &HashSet<DocumentBlockingStylesheetSignature>,
    ) -> bool {
        self.publish_ready_stylesheet_results_in_current_scope(scope, host_ptr);
        self.has_pending_parser_script_blocking_stylesheet_signatures(signatures)
    }

    /// Install the live CSSOM before a script can observe the completed
    /// stylesheet. Element load/error still belongs to a separate Page task.
    pub(crate) fn publish_stylesheet_results_in_current_scope(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        network_owner: Option<crate::frame_owner_model::FrameDocumentTaskOwner>,
        publication: ReadyStylesheetPublication,
    ) {
        let ReadyStylesheetPublication {
            network_results: results,
            client_terminals,
            ready_import_graphs,
        } = publication;
        let optional_resource_fetch_mask = self
            .current_document_resource_loader()
            .map_or(OptionalResourceFetchMask::NONE, |loader| {
                loader.request_client().optional_resource_fetch_mask()
            });
        let mut performance_entries = Vec::new();
        let mut css_subresources = Vec::new();
        let mut import_graph_results: Vec<(
            ConnectedStyleImportRoot,
            Vec<LiveStylesheetImportResponse>,
        )> = Vec::new();
        let mut parsed_responses = Vec::new();
        let host = unsafe { &mut *host_ptr };
        for mut network_result in results {
            if let Some(entry) = network_result.take_resource_performance_entry() {
                performance_entries.push(entry);
            }
            let ConnectedLoadNetworkResult {
                import_options,
                stylesheet_fetch,
                import_roots,
                parsed_stylesheet,
                request_url,
                source_owners,
                resource_type,
                origin_clean,
                result,
                ..
            } = network_result;
            parsed_responses.extend(parsed_stylesheet.iter().cloned());
            let is_import_graph_result = !import_roots.is_empty();
            let import_roots = import_roots
                .into_iter()
                .filter(|root| {
                    host.live_stylesheet(root.stylesheet_id)
                        .is_some_and(|stylesheet| root.matches_stylesheet(&stylesheet))
                })
                .collect::<Vec<_>>();
            let has_stylesheet_install_authority = if is_import_graph_result {
                !import_roots.is_empty()
            } else {
                !source_owners.is_empty()
            };
            if resource_type == SubresourceResourceType::Stylesheet && stylesheet_fetch.is_none() {
                let validated_response = result
                    .as_ref()
                    .ok()
                    .filter(|response| (200..=299).contains(&response.status))
                    .and_then(|response| {
                        crate::stylesheet_blocking::validate_stylesheet_response(
                            &request_url,
                            response.clone(),
                        )
                        .ok()
                    });
                let environment_encoding = import_options
                    .as_ref()
                    .and_then(
                        crate::stylesheet_blocking::StylesheetFetchOptions::environment_encoding,
                    )
                    .or_else(|| {
                        source_owners
                            .first()
                            .and_then(|owner| host.dom_host().owner_document_handle(*owner))
                            .and_then(|document| {
                                host.dom_host().document_character_set_for_handle(document)
                            })
                    });
                let (stylesheet_text, stylesheet_base_url) = validated_response
                    .as_ref()
                    .map(|response| {
                        let protocol_encoding =
                            moli_encoding::encoding_from_response_headers(&response.headers)
                                .map(|encoding| encoding.name());
                        let (text, _) = moli_encoding::decode_css_stylesheet(
                            response.body_bytes(),
                            protocol_encoding,
                            environment_encoding,
                        );
                        (text, response.final_url.clone())
                    })
                    .unwrap_or_else(|| {
                        let final_url = result
                            .as_ref()
                            .ok()
                            .map(|response| response.final_url.clone())
                            .unwrap_or_else(|| request_url.clone());
                        (String::new(), final_url)
                    });
                // A stale completion remains observable as Network and
                // Performance data, but cannot start new requests.
                let font_document = if has_stylesheet_install_authority
                    && validated_response.is_some()
                    && optional_resource_fetch_mask.contains(OptionalResourceFetchMask::FONT)
                {
                    source_owners
                        .first()
                        .and_then(|owner| host.dom_host().owner_document_handle(*owner))
                } else {
                    None
                };
                let mut font_sheet = None;
                if is_import_graph_result {
                    let mut response = LiveStylesheetImportResponse {
                        import_options: import_options.clone(),
                        request_url: request_url.clone(),
                        response_url: stylesheet_base_url.clone(),
                        css_text: stylesheet_text,
                        parsed_stylesheet,
                        successful: validated_response.is_some(),
                        origin_clean,
                    };
                    if let Some(document) = font_document {
                        font_sheet = Some(
                            response
                                .stylesheet_for_discovery(host.inline_style_quirks_mode(document)),
                        );
                    }
                    for root in import_roots {
                        if let Some((_, responses)) =
                            import_graph_results.iter_mut().find(|(candidate, _)| {
                                candidate.owner == root.owner
                                    && candidate.stylesheet_id == root.stylesheet_id
                                    && candidate.contents_revision == root.contents_revision
                                    && candidate.import_generation == root.import_generation
                            })
                        {
                            responses.push(response.clone());
                        } else {
                            import_graph_results.push((root, vec![response.clone()]));
                        }
                    }
                } else {
                    for owner in source_owners.iter().copied() {
                        let Some(prepared) = host.prepare_linked_stylesheet_resource(
                            owner,
                            &stylesheet_text,
                            stylesheet_base_url.clone(),
                            request_url.clone(),
                            origin_clean,
                            parsed_stylesheet.as_ref(),
                        ) else {
                            continue;
                        };
                        if font_document.is_some() && font_sheet.is_none() {
                            font_sheet = prepared.source().parsed_stylesheet();
                        }
                        host.install_linked_stylesheet(
                            crate::document_runtime::InstallLinkedStylesheet::from_prepared(
                                owner,
                                request_url.clone(),
                                prepared,
                            ),
                        );
                    }
                }
                if let (Some(document), Some(sheet)) = (font_document, font_sheet) {
                    for resource in
                        crate::css_resource_urls::stylesheet_load_blocking_font_resources(
                            &sheet,
                            optional_resource_fetch_mask,
                        )
                    {
                        let Some(binding) = host
                            .accept_current_stylesheet_subresource_load_delay_for_document(
                                document,
                            )
                        else {
                            tracing::debug!(
                                url = ?resource.request_url(),
                                kind = ?resource.kind(),
                                "skipping stylesheet subresource for a retired document"
                            );
                            continue;
                        };
                        let resource = resource
                            .with_resource_timing_initiator(Some(stylesheet_base_url.to_string()));
                        css_subresources.push((binding, resource));
                    }
                }
            }
        }
        for (root, responses) in import_graph_results {
            let _ = host.install_and_refresh_live_stylesheet_import_graph(
                root,
                [(None, responses.as_slice())],
            );
        }
        // Roots filtered by revision or generation still leave a completed
        // network record. Only this installation batch needs its native parse.
        for parsed in parsed_responses {
            parsed.discard();
        }
        for blocking_import_graph in ready_import_graphs {
            let (source, roots, graph) = blocking_import_graph.into_parts();
            let mut successful = graph.successful();
            let expected_root_count = roots.len();
            let roots = roots
                .into_iter()
                .filter_map(|root| {
                    if matches!(&source, ReadyStyleImportGraphSource::Inline(_)) {
                        // The current inline operation can survive edits to
                        // ordinary rules. Bind its response to the current
                        // contents once the owner's import graph still matches.
                        let stylesheet = host.owner_live_stylesheet(root.owner)?;
                        return root
                            .matches_import_graph(&stylesheet)
                            .then(|| ConnectedStyleImportRoot::new(root.owner, &stylesheet, None));
                    }
                    host.live_stylesheet(root.stylesheet_id)
                        .is_some_and(|stylesheet| root.matches_stylesheet(&stylesheet))
                        .then_some(root)
                })
                .collect::<Vec<_>>();
            successful &= !roots.is_empty() && roots.len() == expected_root_count;
            let mut response_groups =
                crate::document_runtime::live_stylesheet_import_responses(graph.as_ref());
            if optional_resource_fetch_mask.contains(OptionalResourceFetchMask::FONT)
                && let Some(document) = roots
                    .first()
                    .and_then(|root| host.dom_host().owner_document_handle(root.owner))
            {
                let quirks_mode = host.inline_style_quirks_mode(document);
                for response in response_groups
                    .iter_mut()
                    .flat_map(|(_, responses)| responses)
                {
                    if !response.successful {
                        continue;
                    }
                    for resource in
                        crate::css_resource_urls::stylesheet_load_blocking_font_resources(
                            &response.stylesheet_for_discovery(quirks_mode),
                            optional_resource_fetch_mask,
                        )
                    {
                        let Some(binding) = host
                            .accept_current_stylesheet_subresource_load_delay_for_document(
                                document,
                            )
                        else {
                            continue;
                        };
                        let resource = resource.with_resource_timing_initiator(Some(
                            response.response_url.to_string(),
                        ));
                        css_subresources.push((binding, resource));
                    }
                }
            }
            for root in roots {
                // The fetch graph decides load/error. CSSOM can drop cyclic
                // edges even when every admitted import loaded successfully.
                successful &= host
                    .install_and_refresh_live_stylesheet_import_graph(
                        root,
                        response_groups
                            .iter()
                            .map(|(rule, responses)| (*rule, responses.as_slice())),
                    )
                    .is_some();
            }
            self.complete_ready_style_import_graph(source, successful, graph);
        }
        self.settle_stylesheet_link_clients_in_current_scope(scope, host_ptr, client_terminals);
        self.apply_pending_stylesheet_source_css_projections(scope, host_ptr);
        Self::start_stylesheet_subresource_fetches_in_current_scope(
            scope,
            host_ptr,
            css_subresources,
        );
        if let Some(owner) = network_owner
            && host.current_main_document_task_owner() != Some(owner)
        {
            host.record_stylesheet_resource_timing_for_child(scope, owner, performance_entries);
        } else if !performance_entries.is_empty() {
            // A borrowed document.write method can enter from another realm.
            // Resource Timing belongs to the Window that owns these fetches.
            let context = unsafe { &*host_ptr }
                .page_default_context(scope)
                .unwrap_or_else(|| scope.get_current_context());
            let scope = &mut v8::ContextScope::new(scope, context);
            for entry in performance_entries {
                #[cfg(test)]
                let name = entry.name().to_owned();
                record_resource_performance_entry(scope, entry);
                #[cfg(test)]
                self.notify_stylesheet_timing_for_test(&name);
            }
        }
    }
}
