use std::rc::Rc;

use crate::{
    document_runtime::DomHandle,
    dom::native::{DomHost, Node},
    style_engine::{
        FullStyleWorldSnapshot, IncrementalStyleWorldUpdate, PreparedStyleWorldUpdate,
        StyleSourceId, StyleTreeScopeVersions, StyleViewport, StyleWorldEnvironment,
        StyleWorldUpdatePlan, StyloStyleEnvironment, StyloStylesheetSource,
        link_rel_qualifies_as_stylesheet, stylesheet_owner_type_is_supported,
    },
    stylesheet_blocking::link_rel_includes_token,
};

use super::super::super::super::PageScriptHost;
use super::observation::StyleComputationContext;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct StyleObservationKey {
    source_document: Option<DomHandle>,
    tree_scope_versions: StyleTreeScopeVersions,
}

impl StyleObservationKey {
    pub(super) fn for_document(
        runtime: &PageScriptHost,
        source_document: Option<DomHandle>,
    ) -> Self {
        Self {
            source_document,
            tree_scope_versions: StyleTreeScopeVersions::current(
                runtime.dom_host(),
                source_document,
            ),
        }
    }

    pub(super) fn source_document(&self) -> Option<DomHandle> {
        self.source_document
    }

    pub(super) fn tree_scope_versions(&self) -> StyleTreeScopeVersions {
        self.tree_scope_versions
    }
}

pub(super) fn stylesheet_source_document_for_handle(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> Option<DomHandle> {
    runtime.dom_host().owner_document_handle(handle)
}

pub(in crate::native_bridge::element) fn style_base_url(
    runtime: &PageScriptHost,
    handle: DomHandle,
) -> url::Url {
    let document_handle = if runtime
        .dom_host()
        .node(handle)
        .is_some_and(Node::is_document)
    {
        Some(handle)
    } else {
        runtime
            .dom_host()
            .node(handle)
            .and_then(Node::owner_document)
    };
    document_handle
        .map(|document_handle| {
            if document_handle == runtime.dom_host().document_handle() {
                runtime
                    .dom_host()
                    .document_base_url()
                    .unwrap_or_else(|| runtime.document_url().clone())
            } else {
                runtime
                    .dom_host()
                    .node(document_handle)
                    .and_then(Node::as_document)
                    .map(|document| document.base_url().clone())
                    .unwrap_or_else(|| runtime.document_url().clone())
            }
        })
        .unwrap_or_else(|| runtime.document_url().clone())
}

pub(super) fn prepare_style_world_update(
    runtime: &PageScriptHost,
    key: &StyleObservationKey,
    context: StyleComputationContext,
    media: StyloStyleEnvironment,
    plan: &StyleWorldUpdatePlan,
) -> Rc<PreparedStyleWorldUpdate> {
    let quirks_mode = quirks_mode(runtime, key.source_document());
    let environment = StyleWorldEnvironment::new(
        context.viewport(),
        media,
        quirks_mode,
        key.tree_scope_versions(),
    );
    match plan {
        StyleWorldUpdatePlan::Full => {
            let inputs = complete_style_world_snapshot(runtime, key, context, media);
            #[cfg(test)]
            runtime.note_style_world_full_snapshot_for_test();
            Rc::new(PreparedStyleWorldUpdate::full(environment, inputs))
        }
        StyleWorldUpdatePlan::Incremental(plan) => {
            #[cfg(test)]
            runtime.note_style_world_update_materialization_for_test();
            let document_stylesheet_sources = plan
                .refreshes_document_stylesheets()
                .then(|| document_stylesheet_sources(runtime, key.source_document(), context));
            let shadow_stylesheet_sources = plan
                .shadow_stylesheet_roots()
                .iter()
                .copied()
                .filter(|root| {
                    runtime.dom_host().owner_document_handle(*root) == key.source_document()
                        && runtime
                            .dom_host()
                            .author_shadow_root_host(*root)
                            .is_some_and(|host| runtime.dom_host().is_connected(host))
                })
                .map(|root| (root, shadow_stylesheet_sources(runtime, root, context)))
                .collect();
            let script_custom_property_registrations =
                plan.refreshes_custom_property_registrations().then(|| {
                    key.source_document()
                        .map(|document| {
                            runtime.script_css_custom_property_registration_records(document)
                        })
                        .unwrap_or_default()
                });
            Rc::new(PreparedStyleWorldUpdate::incremental(
                environment,
                IncrementalStyleWorldUpdate::new(
                    document_stylesheet_sources,
                    shadow_stylesheet_sources,
                    plan.connected_shadow_roots().map(|roots| roots.to_vec()),
                    script_custom_property_registrations,
                ),
            ))
        }
    }
}

pub(super) fn stylesheet_query_fallback(
    runtime: &PageScriptHost,
    key: &StyleObservationKey,
    context: StyleComputationContext,
    environment: StyloStyleEnvironment,
) -> Rc<FullStyleWorldSnapshot> {
    complete_style_world_snapshot(runtime, key, context, environment)
}

pub(super) fn stylo_style_environment(
    runtime: &PageScriptHost,
    document: Option<DomHandle>,
    environment_override: Option<StyloStyleEnvironment>,
) -> StyloStyleEnvironment {
    #[cfg(test)]
    runtime.note_style_observation_environment_resolution_for_test();
    environment_override
        .unwrap_or_else(|| StyloStyleEnvironment::from_emulated_media(runtime.emulated_media()))
        .for_document(runtime.dom_host(), document)
}

fn complete_style_world_snapshot(
    runtime: &PageScriptHost,
    key: &StyleObservationKey,
    context: StyleComputationContext,
    environment: StyloStyleEnvironment,
) -> Rc<FullStyleWorldSnapshot> {
    #[cfg(test)]
    runtime.note_style_world_update_materialization_for_test();
    let source_document = key.source_document();
    let mut inputs = FullStyleWorldSnapshot {
        document_stylesheet_sources: document_stylesheet_sources(runtime, source_document, context),
        shadow_stylesheet_sources: Vec::new(),
        script_custom_property_registrations: source_document
            .map(|document| runtime.script_css_custom_property_registration_records(document))
            .unwrap_or_default(),
        environment,
        quirks_mode: quirks_mode(runtime, source_document),
    };
    for root in source_document
        .map(|document| connected_shadow_roots(runtime.dom_host(), document))
        .unwrap_or_default()
    {
        inputs
            .shadow_stylesheet_sources
            .push((root, shadow_stylesheet_sources(runtime, root, context)));
    }
    Rc::new(inputs)
}

pub(super) fn quirks_mode(
    runtime: &PageScriptHost,
    document: Option<DomHandle>,
) -> style::context::QuirksMode {
    document
        .and_then(|document| runtime.dom_host().node(document))
        .and_then(Node::as_document)
        .map(|document| document.quirks_mode())
        .unwrap_or(style::context::QuirksMode::NoQuirks)
}

#[cfg(test)]
pub(super) fn connected_shadow_roots_for_test(
    host: &DomHost,
    document: DomHandle,
) -> Vec<DomHandle> {
    connected_shadow_roots(host, document)
}

fn connected_shadow_roots(host: &DomHost, document: DomHandle) -> Vec<DomHandle> {
    let mut roots = host
        .snapshot_connected_shadow_roots()
        .into_iter()
        // Stylo matches the surrounding author rules against local SVG use
        // instances. A private instance root owns no shadow stylesheet set.
        .filter(|root| {
            host.owner_document_handle(*root) == Some(document)
                && host.author_shadow_root_host(*root).is_some()
        })
        .collect::<Vec<_>>();
    roots.sort_by_key(|root| root.index());
    roots
}

impl PageScriptHost {
    pub(crate) fn document_may_have_css_transition_declarations(
        &self,
        document: DomHandle,
    ) -> bool {
        // Check the inputs before preparing a style world. A negative result
        // keeps readiness from advancing the style caches of unrelated pages.
        if self
            .dom_host()
            .shadow_including_subtree(document)
            .any(|handle| {
                self.dom_host()
                    .dom()
                    .find_attribute(handle, "style")
                    .is_some_and(|attribute| css_text_may_declare_transition(attribute.value()))
            })
        {
            return true;
        }
        if self.author_styles_disabled() {
            return false;
        }
        let scope_may_transition = |scope| {
            active_stylesheet_handles(self, scope, false)
                .into_iter()
                .any(|handle| stylesheet_may_declare_transition(&stylesheet_source(self, handle)))
        };
        scope_may_transition(document)
            || self
                .adopted_style_sheet_sources_for_document(document)
                .iter()
                .any(stylesheet_may_declare_transition)
            || connected_shadow_roots(self.dom_host(), document)
                .into_iter()
                .any(|root| {
                    scope_may_transition(root)
                        || self
                            .shadow_root_adopted_style_sheet_sources(root)
                            .iter()
                            .any(stylesheet_may_declare_transition)
                })
    }

    pub(crate) fn document_has_active_author_stylesheet_sources(
        &self,
        document: DomHandle,
    ) -> bool {
        // Keep detached-source handling aligned with the ordinary document
        // style observation used by stylesheet resource reconciliation.
        if !active_stylesheet_handles(self, document, false).is_empty()
            || self.document_has_adopted_style_sheet_sources(document)
        {
            return true;
        }

        connected_shadow_roots(self.dom_host(), document)
            .into_iter()
            .any(|root| {
                !active_stylesheet_handles(self, root, false).is_empty()
                    || self.shadow_root_has_adopted_style_sheet_sources(root)
            })
    }
}

fn stylesheet_may_declare_transition(source: &StyloStylesheetSource) -> bool {
    let text = source.serialized_css_text();
    css_text_may_declare_transition(&text) || css_text_contains(&text, b"@import")
}

fn css_text_may_declare_transition(text: &str) -> bool {
    // Escaped property names are resolved by the native CSS parser.
    text.contains('\\') || css_text_contains(text, b"transition")
}

fn css_text_contains(text: &str, keyword: &[u8]) -> bool {
    text.as_bytes()
        .windows(keyword.len())
        .any(|window| window.eq_ignore_ascii_case(keyword))
}

fn document_stylesheet_sources(
    runtime: &PageScriptHost,
    source_document: Option<DomHandle>,
    context: StyleComputationContext,
) -> Vec<StyloStylesheetSource> {
    let mut sources = Vec::new();
    if runtime.author_styles_disabled() {
        return sources;
    }
    let Some(document) = source_document else {
        return sources;
    };
    #[cfg(test)]
    runtime.note_style_world_document_scope_materialization_for_test();
    let include_detached = context.read_document.is_some()
        || runtime.dom_host().is_svg_use_resource_document(document);
    for style_handle in active_stylesheet_handles(runtime, document, include_detached) {
        sources.push(stylesheet_source(runtime, style_handle));
    }
    sources.extend(
        runtime
            .adopted_style_sheet_sources_for_document(document)
            .iter()
            .map(|source| {
                let client_id = source
                    .adopted_client_id()
                    .expect("installed adopted stylesheet must have a client id");
                source
                    .clone()
                    .with_source_id(Some(StyleSourceId::document_adopted_style_sheet(
                        document, client_id,
                    )))
            }),
    );
    sources
}

fn shadow_stylesheet_sources(
    runtime: &PageScriptHost,
    root: DomHandle,
    context: StyleComputationContext,
) -> Vec<StyloStylesheetSource> {
    if runtime.author_styles_disabled() {
        return Vec::new();
    }
    #[cfg(test)]
    runtime.note_style_world_shadow_scope_materialization_for_test();
    let mut sources = active_stylesheet_handles(runtime, root, context.read_document.is_some())
        .into_iter()
        .map(|handle| stylesheet_source(runtime, handle))
        .collect::<Vec<_>>();
    sources.extend(
        runtime
            .shadow_root_adopted_style_sheet_sources(root)
            .into_iter()
            .map(|source| {
                let client_id = source
                    .adopted_client_id()
                    .expect("installed adopted stylesheet must have a client id");
                source.with_source_id(Some(StyleSourceId::shadow_root_adopted_style_sheet(
                    root, client_id,
                )))
            }),
    );
    sources
}

pub(super) fn active_stylesheet_handles(
    runtime: &PageScriptHost,
    root: DomHandle,
    include_detached: bool,
) -> Vec<DomHandle> {
    if runtime.author_styles_disabled() {
        return Vec::new();
    }
    let document = runtime.dom_host().node(root).and_then(Node::as_document);
    let default_style = document.and_then(|document| document.preferred_stylesheet_set_name());
    let mut handles = runtime
        .dom_host()
        .stylesheet_candidate_handles_for_tree_scope(root)
        .iter()
        .copied()
        .filter(|handle| {
            let Some(element) = runtime.dom_host().node(*handle).and_then(Node::as_element) else {
                return false;
            };
            let style = element.is_inline_style_element();
            let link = element.is_html_element("link")
                && link_stylesheet_is_enabled(element, default_style);
            (style || link)
                && (include_detached || stylesheet_is_active_in_scope(runtime, root, *handle))
                && stylesheet_owner_type_is_supported(element)
        })
        .collect::<Vec<_>>();
    if document.is_none() {
        return handles;
    }
    let preferred_title = default_style.or_else(|| {
        handles
            .iter()
            .filter_map(|handle| {
                runtime
                    .dom_host()
                    .node(*handle)
                    .and_then(Node::as_element)
                    .and_then(|element| element.attribute("title"))
                    .filter(|title| !title.is_empty())
                    .map(|title| (*handle, title))
            })
            .min_by_key(|(handle, _)| handle.index())
            .map(|(_, title)| title)
    });
    if let Some(preferred_title) = preferred_title {
        handles.retain(|handle| {
            runtime
                .dom_host()
                .get_attribute(*handle, "title")
                .filter(|title| !title.is_empty())
                .is_none_or(|title| title == preferred_title)
        });
    }
    handles
}

pub(super) fn effective_raw_stylesheet_sources(
    runtime: &PageScriptHost,
    root: DomHandle,
    include_detached: bool,
    viewport: StyleViewport,
) -> Vec<StyloStylesheetSource> {
    let environment = StyloStyleEnvironment::from_emulated_media(runtime.emulated_media())
        .for_document(
            runtime.dom_host(),
            runtime.dom_host().owner_document_handle(root),
        );
    active_stylesheet_handles(runtime, root, include_detached)
        .into_iter()
        .map(|handle| stylesheet_source(runtime, handle))
        .filter(|source| source.media_matches(environment, viewport))
        .collect()
}

fn stylesheet_source(runtime: &PageScriptHost, handle: DomHandle) -> StyloStylesheetSource {
    let media = runtime
        .dom_host()
        .get_attribute(handle, "media")
        .unwrap_or_default();
    let Some(element) = runtime.dom_host().node(handle).and_then(Node::as_element) else {
        return StyloStylesheetSource::new(String::new(), style_base_url(runtime, handle))
            .with_owner_media_text(&media);
    };
    if element.is_html_element("link") {
        return runtime
            .linked_stylesheet_source_for_owner(handle)
            .unwrap_or_else(|| {
                StyloStylesheetSource::new(String::new(), style_base_url(runtime, handle))
            })
            .with_source_id(StyleSourceId::linked_style_sheet(
                runtime.dom_host(),
                handle,
            ))
            .with_owner_media_text(&media);
    }
    if element.is_inline_style_element() {
        let dom = runtime.dom_host();
        let source = if dom
            .owner_document_handle(handle)
            .is_some_and(|document| dom.is_svg_use_resource_document(document))
        {
            dom.text_content(handle)
                .map(|css| StyloStylesheetSource::new(css, style_base_url(runtime, handle)))
        } else {
            runtime.owner_style_sheet_source(handle)
        };
        if let Some(source) = source {
            return source
                .with_source_id(StyleSourceId::owner_style_sheet(dom, handle))
                .with_owner_media_text(&media);
        }
    }
    StyloStylesheetSource::new(String::new(), style_base_url(runtime, handle))
        .with_owner_media_text(&media)
}

fn link_stylesheet_is_enabled(
    element: &crate::dom::native::Element,
    default_style: Option<&str>,
) -> bool {
    if element.has_attribute_ns("", "disabled") {
        return false;
    }
    let Some(rel) = element.attribute("rel") else {
        return false;
    };
    let title = element.attribute("title");
    if !link_rel_qualifies_as_stylesheet(Some(rel), title) {
        return false;
    }
    !link_rel_includes_token(rel, "alternate")
        || element.link_explicitly_enabled()
        || default_style.is_some_and(|name| title == Some(name))
}

fn stylesheet_is_active_in_scope(
    runtime: &PageScriptHost,
    root: DomHandle,
    handle: DomHandle,
) -> bool {
    runtime.dom_host().is_connected(handle)
        || runtime
            .child_browsing_context_host_for_document_handle(root)
            .is_some_and(|frame_handle| runtime.dom_host().is_connected(frame_handle))
        || (runtime.dom_host().is_shadow_root(root)
            && runtime
                .dom_host()
                .shadow_root_host(root)
                .is_some_and(|host| runtime.dom_host().is_connected(host)))
}
