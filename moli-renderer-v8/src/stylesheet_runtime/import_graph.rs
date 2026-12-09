//! Fetching and readiness classification for stylesheet import graphs.
//!
//! This module produces the network result and detached parses. Linked and
//! inline stylesheet code decide where to install the graph and take its parses.

use super::*;
use crate::live_stylesheet::{
    MAX_DATA_STYLESHEET_IMPORT_EXPANSIONS, MAX_DATA_STYLESHEET_IMPORT_URL_BYTES,
    decode_data_stylesheet,
};
use crate::stylesheet_blocking::{
    StylesheetFetchOptions, StylesheetFetcher, StylesheetImportNetworkResult,
    StylesheetImportRequestGroup,
};
use futures_util::future::{BoxFuture, Either, join_all};
use moli_css_parse::stylesheet_import_url_identity as import_url_identity;
use moli_encoding::decode_text_for_legacy_web;
use moli_web_mime::{data_url_body_and_mime_type, mime_charset};
use style::context::QuirksMode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::document_runtime) enum DataStylesheetImportReadiness {
    NoImports,
    Imports(Vec<Url>),
    Failed,
}

pub(in crate::document_runtime) enum ConnectedStyleImportReadiness {
    Ready(bool),
    Pending(Vec<Url>),
}

struct PendingStylesheetImport {
    url: Url,
    options: StylesheetFetchOptions,
}

#[derive(Default)]
struct ConnectedNetworkStyleImportGraph {
    pending_urls: VecDeque<PendingStylesheetImport>,
    requested_identities: HashSet<Url>,
}

impl ConnectedNetworkStyleImportGraph {
    fn new(root: Option<(&Url, &Url)>) -> Self {
        Self {
            // Both linked root URLs are ancestors of every branch. An import's
            // redirect target can still be a valid request of a sibling.
            requested_identities: root
                .into_iter()
                .flat_map(|(request, response)| [request, response])
                .map(import_url_identity)
                .collect(),
            ..Self::default()
        }
    }

    fn extend(&mut self, urls: impl IntoIterator<Item = Url>, options: &StylesheetFetchOptions) {
        for url in urls {
            let identity = import_url_identity(&url);
            if self.requested_identities.insert(identity) {
                self.pending_urls.push_back(PendingStylesheetImport {
                    url,
                    options: options.clone(),
                });
            }
        }
    }

    fn response_imports(
        &mut self,
        result: &mut crate::stylesheet_blocking::StylesheetImportNetworkResult,
        quirks_mode: QuirksMode,
    ) -> Vec<Url> {
        let request_identity = import_url_identity(result.request_url());
        self.requested_identities.insert(request_identity.clone());
        let Some(response) = result.terminal().ready_response() else {
            return Vec::new();
        };
        let response_identity = import_url_identity(&response.final_url);
        let Some(stylesheet) = moli_css_parse::parse_for_import_discovery_with_stylo(
            result
                .terminal()
                .stylesheet_text()
                .expect("ready CSS has decoded text"),
            &response.final_url,
            quirks_mode,
        ) else {
            return Vec::new();
        };
        let imports = moli_css_parse::stylesheet_imports_from_native_with_stylo(&stylesheet).urls;
        result.set_parsed_stylesheet(stylesheet);
        imports
            .into_iter()
            .filter(|url| {
                let identity = import_url_identity(url);
                // The response cannot import itself through either URL. Its final
                // URL is not a globally admitted request: a sibling importing it
                // must still pass Fetch and its own request-time CSP check.
                identity != request_identity && identity != response_identity
            })
            .collect()
    }

    fn take_pending(&mut self) -> Vec<PendingStylesheetImport> {
        self.pending_urls.drain(..).collect()
    }
}

pub(crate) fn stylesheet_import_options(
    terminal: &crate::stylesheet_blocking::StylesheetFetchTerminal,
    document_options: &StylesheetFetchOptions,
) -> Option<StylesheetFetchOptions> {
    let response = terminal.ready_response()?;
    let inherits_document_policy = matches!(response.final_url.scheme(), "data" | "blob")
        || (terminal.from_service_worker() && terminal.service_worker_response_url().is_none());
    let policy =
        moli_fetch::response_referrer_policy_from_headers(&response.headers).or_else(|| {
            inherits_document_policy.then(|| {
                moli_fetch::effective_referrer_policy(
                    None,
                    document_options.document_referrer_policy(),
                )
                .to_owned()
            })
        });
    Some(
        StylesheetFetchOptions::for_import(response.final_url.clone(), policy)
            .with_document_referrer_policy(
                document_options
                    .document_referrer_policy()
                    .map(str::to_owned),
            )
            .with_environment_encoding(terminal.stylesheet_encoding().map(str::to_owned)),
    )
}

pub(crate) fn fetch_complete_stylesheet_import_graph(
    stylesheet_fetcher: crate::stylesheet_blocking::RendererStylesheetFetcher,
    document_url: Url,
    groups: Vec<StylesheetImportRequestGroup>,
    render_blocking: bool,
) -> impl Future<Output = crate::stylesheet_blocking::StylesheetImportGraphFetchResult> + Send {
    let options = stylesheet_fetcher.prepare_stylesheet_fetch_options(
        StylesheetFetchOptions::default().with_render_blocking(render_blocking),
    );
    fetch_stylesheet_import_graph(
        stylesheet_fetcher,
        document_url,
        groups,
        None,
        Some(options),
    )
}

pub(super) fn stylesheet_import_readiness(
    check_csp: bool,
    urls: Vec<Url>,
    environment_encoding: Option<&str>,
) -> ConnectedStyleImportReadiness {
    // Defer data imports until the fetch graph can apply the Document policy.
    if check_csp && !urls.is_empty() {
        ConnectedStyleImportReadiness::Pending(urls)
    } else {
        connected_style_import_readiness(urls, environment_encoding)
    }
}

pub(super) fn fetch_stylesheet_import_graph(
    stylesheet_fetcher: crate::stylesheet_blocking::RendererStylesheetFetcher,
    document_url: Url,
    groups: Vec<StylesheetImportRequestGroup>,
    root: Option<&crate::stylesheet_blocking::StylesheetFetch>,
    options: Option<StylesheetFetchOptions>,
) -> impl Future<Output = crate::stylesheet_blocking::StylesheetImportGraphFetchResult> + Send {
    let document_options =
        stylesheet_fetcher.prepare_stylesheet_fetch_options(StylesheetFetchOptions::default());
    let root_terminal = root.and_then(|fetch| fetch.terminal());
    let root_urls = root
        .zip(root_terminal.as_ref())
        .and_then(|(fetch, terminal)| {
            terminal
                .ready_response()
                .map(|response| (fetch.key().request_url(), &response.final_url))
        });
    let render_blocking = root.map_or_else(
        || {
            options
                .as_ref()
                .is_some_and(StylesheetFetchOptions::render_blocking)
        },
        crate::stylesheet_blocking::StylesheetFetch::render_blocking,
    );
    let initial_options = options
        .or_else(|| {
            root_terminal
                .as_deref()
                .and_then(|terminal| stylesheet_import_options(terminal, &document_options))
        })
        .unwrap_or_else(|| document_options.clone())
        .with_render_blocking(render_blocking);
    let mut successful = true;
    let mut data_expansions = 0;
    let mut groups: Vec<_> = groups
        .into_iter()
        .map(|mut group| {
            let mut graph = ConnectedNetworkStyleImportGraph::new(root_urls);
            graph.extend(std::mem::take(&mut group.urls), &initial_options);
            (group, graph)
        })
        .collect();
    let mut responses: Vec<_> = groups
        .iter()
        .map(|(group, _)| (group.rule, Vec::new()))
        .collect();

    // Prepare the initial requests before yielding to the parser. Descendants
    // are prepared after their parent response, under the policy then in force.
    let initial_requests = prepare_import_requests(
        &stylesheet_fetcher,
        &document_url,
        &mut groups,
        &mut data_expansions,
    );
    async move {
        let mut pending_results = join_all(initial_requests).await;
        while !pending_results.is_empty() {
            for (index, result) in pending_results {
                successful &= result.terminal().is_ready();
                let render_blocking = result.render_blocking();
                let import_options =
                    stylesheet_import_options(result.terminal(), &document_options)
                        .map(|options| options.with_render_blocking(render_blocking));
                let mut result = result.with_import_options(import_options.clone());
                let (_, graph) = &mut groups[index];
                let imports = graph.response_imports(&mut result, stylesheet_fetcher.quirks_mode());
                graph.extend(
                    imports,
                    import_options.as_ref().unwrap_or(&document_options),
                );
                responses[index].1.push(result);
            }
            pending_results = join_all(prepare_import_requests(
                &stylesheet_fetcher,
                &document_url,
                &mut groups,
                &mut data_expansions,
            ))
            .await;
        }
        crate::stylesheet_blocking::StylesheetImportGraphFetchResult::from_response_groups(
            successful, responses,
        )
    }
}

fn prepare_import_requests(
    fetcher: &crate::stylesheet_blocking::RendererStylesheetFetcher,
    document_url: &Url,
    groups: &mut [(
        StylesheetImportRequestGroup,
        ConnectedNetworkStyleImportGraph,
    )],
    data_expansions: &mut usize,
) -> Vec<impl Future<Output = (usize, StylesheetImportNetworkResult)> + Send + use<>> {
    let mut pending = Vec::new();
    for (index, (group, graph)) in groups.iter_mut().enumerate() {
        for PendingStylesheetImport { url, options } in graph.take_pending() {
            let expansion = (url.scheme() == "data").then(|| {
                *data_expansions += 1;
                *data_expansions
            });
            let render_blocking = options.render_blocking();
            let start_request = |url: Url| -> BoxFuture<'static, _> {
                let started = moli_time::monotonic_epoch_millis();
                let terminal: BoxFuture<'static, _> = if let Some(expansion) = expansion {
                    Box::pin(std::future::ready(fetch_data_stylesheet_import(
                        fetcher, &url, &options, expansion,
                    )))
                } else {
                    fetcher
                        .clone()
                        .with_request_initiator_type(
                            crate::types::SubresourceRequestInitiatorType::Css,
                        )
                        .fetch_stylesheet_resource(document_url.clone(), url.clone(), options)
                };
                Box::pin(async move {
                    crate::stylesheet_blocking::StylesheetImportNetworkResult::new(
                        url,
                        started,
                        terminal.await,
                    )
                    .with_render_blocking(render_blocking)
                })
            };
            // The data expansion budget applies independently to each graph.
            let request = if let Some(requests) = &group.requests
                && expansion.is_none_or(|count| count <= MAX_DATA_STYLESHEET_IMPORT_EXPANSIONS)
            {
                Either::Left(requests.get_or_start(url, start_request))
            } else {
                Either::Right(start_request(url))
            };
            pending.push(async move { (index, request.await) });
        }
    }
    pending
}

fn fetch_data_stylesheet_import(
    fetcher: &crate::stylesheet_blocking::RendererStylesheetFetcher,
    url: &Url,
    options: &StylesheetFetchOptions,
    expansion: usize,
) -> crate::stylesheet_blocking::StylesheetFetchTerminal {
    use crate::stylesheet_blocking::StylesheetFetchTerminal;
    if let Some(context) = fetcher.csp_context()
        && let Err(error) = context.for_request(None)(url, 0)
    {
        return StylesheetFetchTerminal::network_error(error.to_string());
    }
    if expansion > MAX_DATA_STYLESHEET_IMPORT_EXPANSIONS
        || url.as_str().len() > MAX_DATA_STYLESHEET_IMPORT_URL_BYTES
    {
        return StylesheetFetchTerminal::network_error("data stylesheet import expansion limit");
    }
    let Some((body, mime_type)) = data_url_body_and_mime_type(url.as_str()) else {
        return StylesheetFetchTerminal::network_error("invalid data stylesheet import");
    };
    let text = decode_text_for_legacy_web(&body, mime_charset(&mime_type).as_deref());
    let head = crate::protocol_types::NavigationResponse::from_text_body(
        url.clone(),
        200,
        vec![("Content-Type".to_owned(), mime_type.as_bytes().to_vec())],
        String::new(),
    )
    .head();
    StylesheetFetchTerminal::ready(
        crate::protocol_types::NavigationResponse::from_head_and_body(head, text, body),
        true,
    )
    .with_environment_encoding(options.environment_encoding().map(str::to_owned))
}

pub(in crate::document_runtime) fn data_stylesheet_import_readiness(
    stylesheet_url: &Url,
    environment_encoding: Option<&str>,
) -> DataStylesheetImportReadiness {
    if stylesheet_url.scheme() != "data" {
        return DataStylesheetImportReadiness::NoImports;
    }
    match decoded_data_stylesheet_imports(stylesheet_url, environment_encoding) {
        None => DataStylesheetImportReadiness::Failed,
        Some((urls, _)) if urls.is_empty() => DataStylesheetImportReadiness::NoImports,
        Some((urls, _)) => DataStylesheetImportReadiness::Imports(urls),
    }
}

fn decoded_data_stylesheet_imports(
    stylesheet_url: &Url,
    environment_encoding: Option<&str>,
) -> Option<(Vec<Url>, &'static str)> {
    let (css_text, encoding) = decode_data_stylesheet(stylesheet_url, environment_encoding)?;
    let Some(stylesheet) = moli_css_parse::parse_for_import_discovery_with_stylo(
        &css_text,
        stylesheet_url,
        QuirksMode::NoQuirks,
    ) else {
        return Some((Vec::new(), encoding));
    };
    let imports = moli_css_parse::stylesheet_imports_from_native_with_stylo(&stylesheet);
    (!imports.has_invalid_url).then_some((imports.urls, encoding))
}

fn connected_style_import_readiness(
    mut urls: Vec<Url>,
    environment_encoding: Option<&str>,
) -> ConnectedStyleImportReadiness {
    let mut roots = HashSet::new();
    urls.retain(|url| roots.insert(import_url_identity(url)));
    let mut has_network_imports = false;
    let mut stack = urls
        .iter()
        .cloned()
        .map(|url| (url, environment_encoding))
        .collect::<VecDeque<_>>();
    let mut seen = HashSet::new();
    let mut data_expansions = 0;
    while let Some((url, environment_encoding)) = stack.pop_front() {
        if !seen.insert(import_url_identity(&url)) {
            continue;
        }
        if url.scheme() != "data" {
            has_network_imports = true;
            continue;
        }
        data_expansions += 1;
        if data_expansions > MAX_DATA_STYLESHEET_IMPORT_EXPANSIONS {
            return ConnectedStyleImportReadiness::Ready(false);
        }
        match decoded_data_stylesheet_imports(&url, environment_encoding) {
            None => {
                return ConnectedStyleImportReadiness::Ready(false);
            }
            Some((imports, encoding)) => {
                for import in imports.into_iter().rev() {
                    stack.push_front((import, Some(encoding)));
                }
            }
        }
    }
    if has_network_imports {
        // Preserve local parents so fetching can retain each sheet's referrer
        // state instead of treating its descendants as direct imports.
        ConnectedStyleImportReadiness::Pending(urls)
    } else {
        ConnectedStyleImportReadiness::Ready(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take_pending_urls(graph: &mut ConnectedNetworkStyleImportGraph) -> Vec<Url> {
        graph
            .take_pending()
            .into_iter()
            .map(|request| request.url)
            .collect()
    }

    #[test]
    fn connected_style_import_readiness_preserves_local_parent_sheets() {
        let local =
            Url::parse("data:text/css,@import 'https://example.test/imported.css';").unwrap();
        let direct = Url::parse("https://example.test/direct.css").unwrap();
        let ConnectedStyleImportReadiness::Pending(pending) =
            connected_style_import_readiness(vec![local.clone(), direct.clone()], None)
        else {
            panic!("local sheets with external imports must remain pending");
        };

        assert_eq!(pending, vec![local, direct]);
    }

    #[test]
    fn data_stylesheet_import_readiness_tracks_top_level_imports() {
        let stylesheet_url =
            Url::parse("data:/,@import url('https://example.test/imported.css');").unwrap();

        assert_eq!(
            data_stylesheet_import_readiness(&stylesheet_url, None),
            DataStylesheetImportReadiness::Imports(vec![
                Url::parse("https://example.test/imported.css").unwrap()
            ])
        );
    }

    #[test]
    fn data_stylesheet_import_readiness_uses_css_encoding_precedence() {
        for (mime, expected) in [
            ("text/css", "caf%C3%A9.css"),
            ("text/css;charset=UTF-8", "caf%EF%BF%BD.css"),
        ] {
            let stylesheet = Url::parse(&format!(
                "data:{mime},%40charset%20%22windows-1252%22%3B%40import%20%22https%3A%2F%2Fexample.test%2Fcaf%E9.css%22%3B"
            ))
            .unwrap();
            assert_eq!(
                data_stylesheet_import_readiness(&stylesheet, None),
                DataStylesheetImportReadiness::Imports(vec![
                    Url::parse(&format!("https://example.test/{expected}")).unwrap()
                ])
            );
        }
    }

    #[test]
    fn connected_style_import_readiness_preserves_external_import_order() {
        let first = Url::parse("https://example.test/first.css").unwrap();
        let second = Url::parse("https://example.test/second.css").unwrap();

        let ConnectedStyleImportReadiness::Pending(pending) =
            connected_style_import_readiness(vec![first.clone(), second.clone()], None)
        else {
            panic!("external imports must remain pending");
        };

        assert_eq!(pending, vec![first, second]);
    }

    #[test]
    fn connected_style_import_readiness_deduplicates_url_fragments() {
        let first = Url::parse("https://example.test/shared.css#first").unwrap();
        let duplicate = Url::parse("https://example.test/shared.css#second").unwrap();

        let ConnectedStyleImportReadiness::Pending(pending) =
            connected_style_import_readiness(vec![first.clone(), duplicate], None)
        else {
            panic!("external import must remain pending");
        };

        assert_eq!(pending, vec![first]);
    }

    #[test]
    fn network_style_import_graph_deduplicates_fragments_before_fetch() {
        let first = Url::parse("https://example.test/shared.css#first").unwrap();
        let duplicate = Url::parse("https://example.test/shared.css#second").unwrap();
        let second = Url::parse("https://example.test/second.css").unwrap();
        let mut graph = ConnectedNetworkStyleImportGraph::default();

        graph.extend(
            [first.clone(), duplicate, second.clone()],
            &StylesheetFetchOptions::default(),
        );
        assert_eq!(take_pending_urls(&mut graph), vec![first, second]);
        assert!(graph.take_pending().is_empty());
    }

    #[test]
    fn graph_prepares_only_responses_that_need_import_discovery() {
        use crate::stylesheet_blocking::{StylesheetFetchTerminal, StylesheetImportNetworkResult};

        let url = Url::parse("https://example.test/parent.css").unwrap();
        let response = |css: &str| {
            StylesheetImportNetworkResult::new(
                url.clone(),
                0.0,
                StylesheetFetchTerminal::ready(
                    crate::protocol_types::NavigationResponse::from_text_body(
                        url.clone(),
                        200,
                        Vec::new(),
                        css.to_owned(),
                    ),
                    true,
                ),
            )
        };
        let mut graph = ConnectedNetworkStyleImportGraph::default();
        let mut leaf = response("@media print { p { color: red } }");
        assert!(
            graph
                .response_imports(&mut leaf, QuirksMode::NoQuirks)
                .is_empty()
        );
        assert!(leaf.parsed_stylesheet().is_none());
        let mut nested = response(r#"@\69mport "child.css";"#);
        assert_eq!(
            graph.response_imports(&mut nested, QuirksMode::NoQuirks),
            [url.join("child.css").unwrap()]
        );
        assert!(nested.parsed_stylesheet().is_some());
    }

    #[test]
    fn redirected_import_does_not_admit_its_final_url_for_sibling_requests() {
        use crate::stylesheet_blocking::{StylesheetFetchTerminal, StylesheetImportNetworkResult};

        let alias = Url::parse("https://example.test/alias.css").unwrap();
        let branch = Url::parse("https://example.test/branch.css").unwrap();
        let direct = Url::parse("https://example.test/real.css#direct").unwrap();
        let mut graph = ConnectedNetworkStyleImportGraph::default();
        graph.extend(
            [alias.clone(), branch.clone()],
            &StylesheetFetchOptions::default(),
        );
        assert_eq!(
            take_pending_urls(&mut graph),
            [alias.clone(), branch.clone()]
        );

        let mut redirected = StylesheetImportNetworkResult::new(
            alias,
            0.0,
            StylesheetFetchTerminal::ready(
                crate::protocol_types::NavigationResponse::from_text_body(
                    Url::parse("https://example.test/real.css").unwrap(),
                    200,
                    Vec::new(),
                    "@import './real.css#self';".to_owned(),
                ),
                true,
            ),
        );
        assert!(
            graph
                .response_imports(&mut redirected, QuirksMode::NoQuirks)
                .is_empty()
        );

        let mut sibling = StylesheetImportNetworkResult::new(
            branch.clone(),
            0.0,
            StylesheetFetchTerminal::ready(
                crate::protocol_types::NavigationResponse::from_text_body(
                    branch,
                    200,
                    Vec::new(),
                    "@import './real.css#direct';".to_owned(),
                ),
                true,
            ),
        );
        let imports = graph.response_imports(&mut sibling, QuirksMode::NoQuirks);
        graph.extend(imports, &StylesheetFetchOptions::default());
        assert_eq!(take_pending_urls(&mut graph), [direct]);
        graph.extend(
            [Url::parse("https://example.test/real.css#duplicate").unwrap()],
            &StylesheetFetchOptions::default(),
        );
        assert!(graph.take_pending().is_empty());
    }

    #[test]
    fn root_import_cycles_match_both_request_and_response_urls() {
        let mut root = crate::stylesheet_blocking::StylesheetImportNetworkResult::new(
            Url::parse("https://example.test/root.css").unwrap(),
            0.0,
            crate::stylesheet_blocking::StylesheetFetchTerminal::ready(
                crate::protocol_types::NavigationResponse::from_text_body(
                    Url::parse("https://example.test/redirected.css").unwrap(),
                    200,
                    Vec::new(),
                    concat!(
                        "@import './root.css#cycle';",
                        "@import './redirected.css#cycle';",
                        "@import './leaf.css';",
                    )
                    .to_owned(),
                ),
                true,
            ),
        );
        let response_url = &root.terminal().ready_response().unwrap().final_url;
        let mut graph =
            ConnectedNetworkStyleImportGraph::new(Some((root.request_url(), response_url)));
        let imports = graph.response_imports(&mut root, QuirksMode::NoQuirks);
        assert_eq!(
            imports,
            [Url::parse("https://example.test/leaf.css").unwrap()]
        );
        graph.extend(imports, &StylesheetFetchOptions::default());
        graph.extend(
            [
                root.request_url().clone(),
                Url::parse("https://example.test/redirected.css#nested-cycle").unwrap(),
            ],
            &StylesheetFetchOptions::default(),
        );
        assert_eq!(
            take_pending_urls(&mut graph),
            [Url::parse("https://example.test/leaf.css").unwrap()]
        );
    }

    #[test]
    fn network_style_import_graph_leaves_admission_to_resource_scheduler() {
        let urls = (0..1_100)
            .map(|index| Url::parse(&format!("https://example.test/import-{index}.css")).unwrap());
        let mut graph = ConnectedNetworkStyleImportGraph::default();

        graph.extend(urls, &StylesheetFetchOptions::default());

        assert_eq!(graph.take_pending().len(), 1_100);
        assert!(graph.take_pending().is_empty());
    }
}
