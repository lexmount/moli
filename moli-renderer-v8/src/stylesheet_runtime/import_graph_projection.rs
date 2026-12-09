//! Renderer projections of a stylesheet import graph result.
//!
//! Graph acquisition does not know about DOM owners. This module is the one
//! boundary that decorates a terminal graph for network observation or turns
//! it into the inputs consumed by the live CSSOM installer.

use super::*;
use crate::stylesheet_blocking::{StylesheetImportRequestGroup, StylesheetImportRuleId};

pub(in crate::document_runtime) async fn fetch_observed_stylesheet_import_graph(
    stylesheet_fetcher: crate::stylesheet_blocking::RendererStylesheetFetcher,
    document_url: Url,
    urls: Vec<Url>,
    options: Option<crate::stylesheet_blocking::StylesheetFetchOptions>,
    source_owners: Vec<DomHandle>,
    linked_root: Option<&crate::stylesheet_blocking::StylesheetFetch>,
) -> (
    Arc<crate::stylesheet_blocking::StylesheetImportGraphFetchResult>,
    Vec<ConnectedLoadNetworkResult>,
) {
    let graph = Arc::new(
        super::import_graph::fetch_stylesheet_import_graph(
            stylesheet_fetcher,
            document_url,
            vec![StylesheetImportRequestGroup {
                rule: None,
                urls,
                requests: None,
            }],
            linked_root,
            options,
        )
        .await,
    );
    let network_results = graph
        .network_results()
        .iter()
        .map(|result| {
            let request_url = result.request_url().clone();
            let start_monotonic_millis = result.start_monotonic_millis();
            let terminal = result.terminal();
            let origin_clean = terminal.origin_clean().unwrap_or(false);
            let parsed_stylesheet = result.parsed_stylesheet().cloned();
            let import_options = result.import_options().cloned();
            let render_blocking = result.render_blocking();
            let resource_timing = crate::stylesheet_blocking::stylesheet_resource_timing(
                terminal,
                &request_url,
                "css",
                None,
            )
            .map(Box::new);
            let result = terminal.physical().as_result();
            ConnectedLoadNetworkResult {
                resource_timing,
                resource_timing_initiator_type: "css",
                render_blocking,
                import_options,
                skip_resource_timing: !terminal.records_resource_timing(),
                stylesheet_fetch: None,
                blocking_operation: None,
                source_operation: None,
                import_roots: Vec::new(),
                parsed_stylesheet,
                request_url,
                source_owners: source_owners.clone(),
                resource_type: SubresourceResourceType::Stylesheet,
                start_monotonic_millis: Some(start_monotonic_millis),
                origin_clean,
                result,
            }
        })
        .collect();
    (graph, network_results)
}

pub(crate) fn live_stylesheet_import_responses(
    graph: &crate::stylesheet_blocking::StylesheetImportGraphFetchResult,
) -> Vec<(
    Option<StylesheetImportRuleId>,
    Vec<crate::live_stylesheet::LiveStylesheetImportResponse>,
)> {
    graph
        .response_groups()
        .map(|(rule, responses)| {
            let responses =
                responses
                    .iter()
                    .map(|result| {
                        let terminal = result.terminal();
                        let ready_response = terminal.ready_response();
                        crate::live_stylesheet::LiveStylesheetImportResponse {
                        import_options: result.import_options().cloned(),
                        request_url: result.request_url().clone(),
                        response_url: match terminal.physical() {
                            crate::stylesheet_blocking::StylesheetPhysicalOutcome::Response(
                                response,
                            ) => response.final_url.clone(),
                            crate::stylesheet_blocking::StylesheetPhysicalOutcome::NetworkError(
                                _,
                            ) => result.request_url().clone(),
                        },
                        css_text: terminal.stylesheet_text().map(str::to_owned).unwrap_or_default(),
                        parsed_stylesheet: result.parsed_stylesheet().cloned(),
                        successful: ready_response.is_some(),
                        origin_clean: terminal.origin_clean().unwrap_or(false),
                    }
                    })
                    .collect();
            (rule, responses)
        })
        .collect()
}
