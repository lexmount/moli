//! Renderer-independent stylesheet blocking discovery contract.
//!
//! The DOM owns candidate membership and order. This module only reads that
//! canonical registry and produces load inputs with independent script-blocking
//! eligibility. The embedder supplies the Document media environment.

use std::collections::HashSet;

use url::Url;

use moli_dom::{
    NodeId,
    native::{DomHost, NativeDom, NativeNodeId, Node},
};

use crate::fetcher::StylesheetFetchOptions;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StylesheetLinkDisposition {
    Blocking {
        url: Url,
        options: StylesheetFetchOptions,
    },
    LoadOnly {
        url: Url,
        options: StylesheetFetchOptions,
    },
}

impl StylesheetLinkDisposition {
    pub fn url(&self) -> &Url {
        match self {
            Self::Blocking { url, .. } | Self::LoadOnly { url, .. } => url,
        }
    }

    pub fn options(&self) -> &StylesheetFetchOptions {
        match self {
            Self::Blocking { options, .. } | Self::LoadOnly { options, .. } => options,
        }
    }

    pub fn is_blocking(&self) -> bool {
        matches!(self, Self::Blocking { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StylesheetPreloadLinkRequest {
    url: Url,
    options: StylesheetFetchOptions,
}

impl StylesheetPreloadLinkRequest {
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn options(&self) -> &StylesheetFetchOptions {
        &self.options
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentOwnedBlockingStylesheetCandidate {
    Link {
        node_id: NodeId,
        url: Url,
        options: StylesheetFetchOptions,
    },
    ParserCreatedStyleImport {
        node_id: NodeId,
        urls: Vec<Url>,
        render_blocking: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DocumentBlockingStylesheetSignature {
    Link {
        url: Url,
        options: StylesheetFetchOptions,
    },
    ParserCreatedStyleImport {
        urls: Vec<Url>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentOwnedBlockingStylesheet {
    node_id: NodeId,
    signature: DocumentBlockingStylesheetSignature,
    render_blocking: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentOwnedStylesheetDiscoveryInput {
    node_id: NodeId,
    signature: DocumentBlockingStylesheetSignature,
    blocks_scripts: bool,
    render_blocking: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum StylesheetOwnerKind {
    HtmlLink,
    HtmlStyle,
    XmlStylesheet {
        alternate: bool,
    },
    #[default]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StylesheetElementRead {
    kind: StylesheetOwnerKind,
    parser_created: bool,
    parser_blocking_eligible: bool,
    render_blocking_eligible: bool,
    rel: Option<String>,
    href: Option<String>,
    query_encoding: Option<&'static encoding_rs::Encoding>,
    as_attr: Option<String>,
    type_attr: Option<String>,
    disabled: bool,
    media: Option<String>,
    cross_origin: Option<String>,
    referrer_policy: Option<String>,
    integrity: Option<String>,
    nonce: Option<String>,
    charset: Option<String>,
    fetch_priority: Option<String>,
}

impl StylesheetElementRead {
    pub fn from_dom(dom: &NativeDom, node_id: NativeNodeId) -> Option<Self> {
        let node = dom.node(node_id)?;
        if let Some(pi) = node.xml_stylesheet_instruction() {
            return Some(Self {
                kind: StylesheetOwnerKind::XmlStylesheet {
                    alternate: pi.attribute("alternate") == Some("yes"),
                },
                parser_created: node.flags().parser_created(),
                parser_blocking_eligible: node.flags().parser_created(),
                href: pi.attribute("href").map(str::to_owned),
                media: pi.attribute("media").map(str::to_owned),
                charset: pi.attribute("charset").map(str::to_owned),
                ..Self::default()
            });
        }
        let element = node.as_element()?;
        if element.is_declarative_css_module() {
            return None;
        }
        let parser_blocking_eligible = if element.is_html_element("link") {
            element.link_created_by_parser()
        } else {
            node.flags().parser_created() && !element.style_children_parsing()
        };
        let potentially_render_blocking = parser_blocking_eligible
            || element
                .attribute_ns("", "blocking")
                .is_some_and(|blocking| link_rel_includes_token(blocking, "render"));
        let render_blocking_eligible = potentially_render_blocking
            && node.is_connected()
            && node.owner_document().is_some_and(|document| {
                dom.document_allows_adding_render_blocking_elements(document)
            });
        let href = element.attribute("href");
        let query_encoding = href.filter(|href| href.contains('?')).and_then(|_| {
            let document = dom.node(node.owner_document()?)?.as_document()?;
            moli_encoding::form_output_encoding_for_label(document.character_set())
        });
        Some(Self {
            kind: if element.is_html_element("link") {
                StylesheetOwnerKind::HtmlLink
            } else if element.is_html_element("style") {
                StylesheetOwnerKind::HtmlStyle
            } else {
                StylesheetOwnerKind::Other
            },
            parser_created: node.flags().parser_created(),
            parser_blocking_eligible,
            render_blocking_eligible,
            rel: element.attribute("rel").map(str::to_owned),
            href: href.map(str::to_owned),
            query_encoding,
            as_attr: element.attribute("as").map(str::to_owned),
            type_attr: element.attribute("type").map(str::to_owned),
            disabled: element.attribute("disabled").is_some(),
            media: element.attribute("media").map(str::to_owned),
            cross_origin: element.attribute("crossorigin").map(str::to_owned),
            referrer_policy: element.attribute("referrerpolicy").map(str::to_owned),
            integrity: element.attribute("integrity").map(str::to_owned),
            nonce: element
                .cryptographic_nonce()
                .or_else(|| element.attribute("nonce"))
                .map(str::to_owned),
            charset: element.attribute("charset").map(str::to_owned),
            fetch_priority: element.attribute("fetchpriority").map(str::to_owned),
        })
    }

    fn link_url(
        &self,
        document: &(impl StylesheetBlockingReadView + ?Sized),
        node_id: NativeNodeId,
    ) -> Option<Url> {
        let href = self.href.as_deref()?;
        let base = document.stylesheet_base_url_clone(node_id)?;
        resolve_link_url(&base, href, self.query_encoding)
    }

    #[cfg(test)]
    pub(crate) fn parser_created_html_link_for_test(href: &str, media: Option<&str>) -> Self {
        Self {
            kind: StylesheetOwnerKind::HtmlLink,
            parser_created: true,
            parser_blocking_eligible: true,
            rel: Some("stylesheet".to_owned()),
            href: Some(href.to_owned()),
            media: media.map(str::to_owned),
            ..Self::default()
        }
    }
}

impl DocumentOwnedBlockingStylesheet {
    pub fn from_candidate(candidate: &DocumentOwnedBlockingStylesheetCandidate) -> Self {
        Self {
            node_id: candidate.node_id(),
            signature: DocumentBlockingStylesheetSignature::from_candidate(candidate),
            render_blocking: candidate.render_blocking(),
        }
    }

    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    pub fn signature(&self) -> &DocumentBlockingStylesheetSignature {
        &self.signature
    }

    pub(crate) fn render_blocking(&self) -> bool {
        self.render_blocking
    }
}

impl DocumentOwnedStylesheetDiscoveryInput {
    pub fn blocks_scripts(&self) -> bool {
        self.blocks_scripts
    }

    pub fn render_blocking(&self) -> bool {
        self.render_blocking
    }

    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    pub fn with_node_id(mut self, node_id: NodeId) -> Self {
        self.node_id = node_id;
        self
    }

    pub fn signature(&self) -> &DocumentBlockingStylesheetSignature {
        &self.signature
    }
}

impl From<&DocumentOwnedBlockingStylesheet> for DocumentOwnedStylesheetDiscoveryInput {
    fn from(blocker: &DocumentOwnedBlockingStylesheet) -> Self {
        Self {
            node_id: blocker.node_id(),
            signature: blocker.signature().clone(),
            blocks_scripts: true,
            render_blocking: blocker.render_blocking(),
        }
    }
}

impl From<&DocumentOwnedBlockingStylesheetCandidate> for DocumentOwnedStylesheetDiscoveryInput {
    fn from(candidate: &DocumentOwnedBlockingStylesheetCandidate) -> Self {
        Self {
            node_id: candidate.node_id(),
            signature: DocumentBlockingStylesheetSignature::from_candidate(candidate),
            blocks_scripts: true,
            render_blocking: candidate.render_blocking(),
        }
    }
}

impl DocumentOwnedBlockingStylesheetCandidate {
    pub fn node_id(&self) -> NodeId {
        match self {
            Self::Link { node_id, .. } | Self::ParserCreatedStyleImport { node_id, .. } => *node_id,
        }
    }

    fn render_blocking(&self) -> bool {
        match self {
            Self::Link { options, .. } => options.render_blocking(),
            Self::ParserCreatedStyleImport {
                render_blocking, ..
            } => *render_blocking,
        }
    }
}

impl DocumentBlockingStylesheetSignature {
    pub fn from_candidate(candidate: &DocumentOwnedBlockingStylesheetCandidate) -> Self {
        match candidate {
            DocumentOwnedBlockingStylesheetCandidate::Link { url, options, .. } => Self::Link {
                url: url.clone(),
                options: options.clone(),
            },
            DocumentOwnedBlockingStylesheetCandidate::ParserCreatedStyleImport { urls, .. } => {
                Self::ParserCreatedStyleImport { urls: urls.clone() }
            }
        }
    }
}

pub trait StylesheetBlockingReadView {
    /// Match using this read view's Document environment. Executable embedders
    /// must provide native evaluation; page-authored JavaScript is never called.
    fn media_query_matches(&self, media: &str) -> bool;

    fn stylesheet_element(&self, node_id: NativeNodeId) -> Option<StylesheetElementRead>;
    fn child_ids(&self, node_id: NativeNodeId) -> Vec<NativeNodeId>;
    fn child_text_content(&self, node_id: NativeNodeId) -> String;
    fn final_url_clone(&self) -> Option<Url>;
    fn document_base_url_clone(&self) -> Option<Url>;
    fn stylesheet_base_url_clone(&self, _node_id: NativeNodeId) -> Option<Url> {
        self.document_base_url_clone()
    }

    fn inline_style_import_urls(&self, node_id: NativeNodeId) -> Vec<Url> {
        self.stylesheet_base_url_clone(node_id)
            .map_or_else(Vec::new, |base_url| {
                extract_css_import_urls(&base_url, &self.child_text_content(node_id))
            })
    }

    fn document_node_id(&self) -> NativeNodeId;
    fn document_is_quirks_mode(&self) -> bool;

    fn document_order_stylesheet_candidate_ids_before(
        &self,
        target_node_id: Option<NodeId>,
    ) -> Vec<NativeNodeId>;
}

impl StylesheetBlockingReadView for NativeDom {
    fn media_query_matches(&self, media: &str) -> bool {
        default_screen_media_query_matches(media, self.document_is_quirks_mode())
    }

    fn stylesheet_element(&self, node_id: NativeNodeId) -> Option<StylesheetElementRead> {
        StylesheetElementRead::from_dom(self, node_id)
    }

    fn child_ids(&self, node_id: NativeNodeId) -> Vec<NativeNodeId> {
        self.child_ids(node_id).collect()
    }

    fn child_text_content(&self, node_id: NativeNodeId) -> String {
        NativeDom::child_text_content(self, node_id)
    }

    fn final_url_clone(&self) -> Option<Url> {
        self.final_url().cloned()
    }

    fn document_base_url_clone(&self) -> Option<Url> {
        NativeDom::document(self).map(|document| document.base_url().clone())
    }

    fn document_node_id(&self) -> NativeNodeId {
        self.document_node_id()
    }

    fn document_is_quirks_mode(&self) -> bool {
        self.document()
            .is_some_and(|document| document.is_quirks_mode())
    }

    fn document_order_stylesheet_candidate_ids_before(
        &self,
        target_node_id: Option<NodeId>,
    ) -> Vec<NativeNodeId> {
        self.stylesheet_candidate_handles_before_in_tree_scope(
            self.document_node_id(),
            target_node_id.map(|node_id| NativeNodeId::new(node_id.index())),
        )
    }
}

impl StylesheetBlockingReadView for DomHost {
    fn media_query_matches(&self, media: &str) -> bool {
        default_screen_media_query_matches(media, self.document_is_quirks_mode())
    }

    fn stylesheet_element(&self, node_id: NativeNodeId) -> Option<StylesheetElementRead> {
        StylesheetElementRead::from_dom(self.dom(), node_id)
    }

    fn child_ids(&self, node_id: NativeNodeId) -> Vec<NativeNodeId> {
        self.child_handles(node_id).collect()
    }

    fn child_text_content(&self, node_id: NativeNodeId) -> String {
        self.dom().child_text_content(node_id)
    }

    fn final_url_clone(&self) -> Option<Url> {
        self.node(self.document_handle())
            .and_then(Node::as_document)
            .map(|document| document.url().clone())
    }

    fn document_base_url_clone(&self) -> Option<Url> {
        self.node(self.document_handle())
            .and_then(Node::as_document)
            .map(|document| document.base_url().clone())
    }

    fn stylesheet_base_url_clone(&self, node_id: NativeNodeId) -> Option<Url> {
        let document = self.owner_document_handle(node_id)?;
        self.document_base_url_for_handle(document)
    }

    fn document_node_id(&self) -> NativeNodeId {
        self.document_handle()
    }

    fn document_is_quirks_mode(&self) -> bool {
        self.node(self.document_handle())
            .and_then(Node::as_document)
            .is_some_and(|document| document.is_quirks_mode())
    }

    fn document_order_stylesheet_candidate_ids_before(
        &self,
        target_node_id: Option<NodeId>,
    ) -> Vec<NativeNodeId> {
        self.stylesheet_candidate_handles_before_in_tree_scope(
            self.document_handle(),
            target_node_id.map(|node_id| NativeNodeId::new(node_id.index())),
        )
    }
}

pub fn stylesheet_link_disposition(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    node_id: NodeId,
) -> Option<StylesheetLinkDisposition> {
    stylesheet_link_disposition_in_view(document, node_id)
}

pub fn style_element_render_blocking(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    node_id: NativeNodeId,
) -> bool {
    document.stylesheet_element(node_id).is_some_and(|element| {
        element.kind == StylesheetOwnerKind::HtmlStyle
            && element.render_blocking_eligible
            && document.media_query_matches(element.media.as_deref().unwrap_or_default())
    })
}

/// Match speculative link requests to DOM discovery using the document's
/// query encoding. The link's charset attribute only affects response decoding.
pub fn resolve_link_url(
    base: &Url,
    href: &str,
    query_encoding: Option<&'static encoding_rs::Encoding>,
) -> Option<Url> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let Some(encoding) = query_encoding.filter(|encoding| *encoding != encoding_rs::UTF_8) else {
        return base.join(href).ok();
    };
    Url::options()
        .base_url(Some(base))
        .encoding_override(Some(&|query| {
            moli_encoding::encode_url_query_for_url_parser(query, encoding)
        }))
        .parse(href)
        .ok()
}

pub fn stylesheet_preload_link_request(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    node_id: NodeId,
) -> Option<StylesheetPreloadLinkRequest> {
    let native_node_id = NativeNodeId::new(node_id.index());
    let element = document.stylesheet_element(native_node_id)?;
    if element.kind != StylesheetOwnerKind::HtmlLink
        || element.disabled
        || element
            .type_attr
            .as_deref()
            .is_some_and(|value| !value.is_empty() && !moli_web_mime::is_css_mime(value))
    {
        return None;
    }
    let rel = element.rel.as_deref()?;
    if !link_rel_includes_token(rel, "preload")
        || !element
            .as_attr
            .as_deref()
            .is_some_and(|value| value.eq_ignore_ascii_case("style"))
    {
        return None;
    }
    let url = element.link_url(document, native_node_id)?;
    let options = StylesheetFetchOptions::from_link_attributes(
        element.cross_origin.as_deref(),
        element.referrer_policy.as_deref(),
        element.integrity.as_deref(),
        element.nonce.as_deref(),
        element.charset.as_deref(),
        element.fetch_priority.as_deref(),
    )
    .with_quirks_mode_mime_compatibility(document.document_is_quirks_mode());
    Some(StylesheetPreloadLinkRequest { url, options })
}

fn stylesheet_link_disposition_in_view(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    node_id: NodeId,
) -> Option<StylesheetLinkDisposition> {
    let native_node_id = NativeNodeId::new(node_id.index());
    let element = document.stylesheet_element(native_node_id)?;
    let is_alternate = match element.kind {
        StylesheetOwnerKind::XmlStylesheet { alternate } => alternate,
        StylesheetOwnerKind::HtmlLink => {
            let rel = element.rel.as_deref()?;
            if !link_rel_includes_token(rel, "stylesheet")
                || element.disabled
                || !stylesheet_type_is_supported(element.type_attr.as_deref())
            {
                return None;
            }
            link_rel_includes_token(rel, "alternate")
        }
        _ => return None,
    };

    let url = element.link_url(document, native_node_id)?;
    let options = StylesheetFetchOptions::from_link_attributes(
        element.cross_origin.as_deref(),
        element.referrer_policy.as_deref(),
        element.integrity.as_deref(),
        element.nonce.as_deref(),
        element.charset.as_deref(),
        element.fetch_priority.as_deref(),
    )
    .with_quirks_mode_mime_compatibility(document.document_is_quirks_mode());
    let blocking =
        !is_alternate && document.media_query_matches(element.media.as_deref().unwrap_or_default());
    let options = options
        .with_render_blocking(blocking && element.render_blocking_eligible)
        .with_synchronous_data_load(
            url.scheme() == "data"
                && (matches!(element.kind, StylesheetOwnerKind::XmlStylesheet { .. })
                    || (element.parser_created && is_alternate)),
        );
    Some(if blocking {
        StylesheetLinkDisposition::Blocking { url, options }
    } else {
        StylesheetLinkDisposition::LoadOnly { url, options }
    })
}

pub fn link_rel_includes_token(rel: &str, token: &str) -> bool {
    rel.split_ascii_whitespace()
        .any(|candidate| candidate.eq_ignore_ascii_case(token))
}

pub fn connected_preload_like_link_url(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    node_id: NodeId,
) -> Option<Url> {
    let native_node_id = NativeNodeId::new(node_id.index());
    let element = document.stylesheet_element(native_node_id)?;
    if element.kind != StylesheetOwnerKind::HtmlLink {
        return None;
    }
    let rel = element.rel.as_deref()?;
    if !(link_rel_includes_token(rel, "preload")
        || link_rel_includes_token(rel, "modulepreload")
        || link_rel_includes_token(rel, "prefetch")
        || link_rel_includes_token(rel, "compression-dictionary"))
    {
        return None;
    }
    element.link_url(document, native_node_id)
}

pub fn preload_like_link_loads_stylesheet(rel: &str, as_attr: Option<&str>, href: &str) -> bool {
    if link_rel_includes_token(rel, "preload") {
        return as_attr.is_some_and(|value| value.eq_ignore_ascii_case("style"));
    }
    if !link_rel_includes_token(rel, "modulepreload") {
        return false;
    }
    match as_attr.map(str::trim) {
        Some(value) if !value.is_empty() => value.eq_ignore_ascii_case("style"),
        _ => href
            .split(['?', '#'])
            .next()
            .is_some_and(|path| path.ends_with(".css")),
    }
}

fn stylesheet_type_is_supported(value: Option<&str>) -> bool {
    value.is_none_or(|value| {
        let value = value.trim();
        value.is_empty() || value.eq_ignore_ascii_case("text/css")
    })
}

pub fn collect_blocking_stylesheet_nodes_before(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    target_node_id: NodeId,
) -> Vec<NodeId> {
    document
        .document_order_stylesheet_candidate_ids_before(Some(target_node_id))
        .into_iter()
        .filter_map(|node_id| {
            let node_id = NodeId::new(node_id.index());
            stylesheet_link_disposition(document, node_id)
                .is_some_and(|disposition| disposition.is_blocking())
                .then_some(node_id)
        })
        .collect()
}

fn collect_document_owned_blocking_stylesheet_candidates_impl(
    document: &(impl StylesheetBlockingReadView + ?Sized),
) -> Vec<DocumentOwnedBlockingStylesheetCandidate> {
    collect_document_owned_blocking_stylesheet_candidates_before_impl(document, None)
}

pub fn collect_document_owned_blocking_stylesheet_candidates(
    document: &(impl StylesheetBlockingReadView + ?Sized),
) -> Vec<DocumentOwnedBlockingStylesheetCandidate> {
    collect_document_owned_blocking_stylesheet_candidates_impl(document)
}

pub fn collect_document_owned_blocking_stylesheets(
    document: &(impl StylesheetBlockingReadView + ?Sized),
) -> Vec<DocumentOwnedBlockingStylesheet> {
    collect_document_owned_blocking_stylesheet_candidates(document)
        .iter()
        .map(DocumentOwnedBlockingStylesheet::from_candidate)
        .collect()
}

pub fn collect_document_owned_blocking_stylesheet_nodes_before(
    document: &NativeDom,
    target_node_id: NodeId,
) -> Vec<NodeId> {
    collect_document_owned_blocking_stylesheet_candidates_before_impl(document, target_node_id)
        .into_iter()
        .map(|candidate| candidate.node_id())
        .collect()
}

fn collect_document_owned_blocking_stylesheet_candidates_before_impl(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    target_node_id: impl Into<Option<NodeId>>,
) -> Vec<DocumentOwnedBlockingStylesheetCandidate> {
    let mut out = Vec::new();
    for node_id in document.document_order_stylesheet_candidate_ids_before(target_node_id.into()) {
        let node_id = NodeId::new(node_id.index());
        if let Some(candidate) =
            document_owned_blocking_stylesheet_candidate_for_node(document, node_id)
        {
            out.push(candidate);
        }
    }
    out
}

pub fn document_owned_stylesheet_discovery_input_for_node(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    node_id: NodeId,
) -> Option<DocumentOwnedStylesheetDiscoveryInput> {
    let element = document.stylesheet_element(NativeNodeId::new(node_id.index()))?;
    if !element.parser_blocking_eligible {
        return None;
    }
    if let Some(disposition) = stylesheet_link_disposition_in_view(document, node_id) {
        return Some(DocumentOwnedStylesheetDiscoveryInput {
            node_id,
            signature: DocumentBlockingStylesheetSignature::Link {
                url: disposition.url().clone(),
                options: disposition.options().clone(),
            },
            blocks_scripts: disposition.is_blocking(),
            render_blocking: disposition.options().render_blocking(),
        });
    }
    parser_created_style_import_urls(document, node_id).map(|urls| {
        let blocks_scripts =
            document.media_query_matches(element.media.as_deref().unwrap_or_default());
        DocumentOwnedStylesheetDiscoveryInput {
            node_id,
            signature: DocumentBlockingStylesheetSignature::ParserCreatedStyleImport { urls },
            blocks_scripts,
            render_blocking: blocks_scripts && element.render_blocking_eligible,
        }
    })
}

pub fn document_owned_blocking_stylesheet_candidate_for_node(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    node_id: NodeId,
) -> Option<DocumentOwnedBlockingStylesheetCandidate> {
    let input = document_owned_stylesheet_discovery_input_for_node(document, node_id)?;
    if !input.blocks_scripts() {
        return None;
    }
    Some(match input.signature {
        DocumentBlockingStylesheetSignature::Link { url, options } => {
            DocumentOwnedBlockingStylesheetCandidate::Link {
                node_id,
                url,
                options,
            }
        }
        DocumentBlockingStylesheetSignature::ParserCreatedStyleImport { urls } => {
            DocumentOwnedBlockingStylesheetCandidate::ParserCreatedStyleImport {
                node_id,
                urls,
                render_blocking: input.render_blocking,
            }
        }
    })
}

pub fn collect_document_owned_blocking_stylesheets_before_in_view(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    target_node_id: NodeId,
) -> Vec<DocumentOwnedBlockingStylesheet> {
    collect_document_owned_blocking_stylesheet_candidates_before_impl(document, target_node_id)
        .iter()
        .map(DocumentOwnedBlockingStylesheet::from_candidate)
        .collect()
}

pub fn collect_document_owned_blocking_stylesheets_before(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    target_node_id: NodeId,
) -> Vec<DocumentOwnedBlockingStylesheet> {
    collect_document_owned_blocking_stylesheets_before_in_view(document, target_node_id)
}

pub fn collect_document_owned_blocking_stylesheet_discovery_inputs_before_in_view(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    target_node_ids: impl IntoIterator<Item = NodeId>,
) -> Vec<DocumentOwnedStylesheetDiscoveryInput> {
    let mut discovered_inputs = Vec::new();
    let mut discovered_blocker_node_ids = HashSet::new();
    for target_node_id in target_node_ids {
        for blocker in
            collect_document_owned_blocking_stylesheets_before_in_view(document, target_node_id)
        {
            if discovered_blocker_node_ids.insert(blocker.node_id()) {
                discovered_inputs.push(DocumentOwnedStylesheetDiscoveryInput::from(&blocker));
            }
        }
    }
    discovered_inputs
}

pub fn document_node_precedes(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    candidate_node_id: NodeId,
    target_node_id: NodeId,
) -> bool {
    let mut found_candidate = false;
    let mut stop = false;
    document_node_precedes_until(
        document,
        document.document_node_id(),
        candidate_node_id,
        target_node_id,
        &mut found_candidate,
        &mut stop,
    );
    found_candidate
}

fn document_node_precedes_until(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    node_id: NativeNodeId,
    candidate_node_id: NodeId,
    target_node_id: NodeId,
    found_candidate: &mut bool,
    stop: &mut bool,
) {
    if *stop {
        return;
    }
    let current_node_id = NodeId::new(node_id.index());
    if current_node_id == target_node_id {
        *stop = true;
        return;
    }
    if current_node_id == candidate_node_id {
        *found_candidate = true;
    }

    for child in document.child_ids(node_id) {
        document_node_precedes_until(
            document,
            child,
            candidate_node_id,
            target_node_id,
            found_candidate,
            stop,
        );
        if *stop {
            break;
        }
    }
}

fn parser_created_style_import_urls(
    document: &(impl StylesheetBlockingReadView + ?Sized),
    node_id: NodeId,
) -> Option<Vec<Url>> {
    let native_node_id = NativeNodeId::new(node_id.index());
    let element = document.stylesheet_element(native_node_id)?;
    if element.kind != StylesheetOwnerKind::HtmlStyle || !element.parser_blocking_eligible {
        return None;
    }
    if !moli_web_mime::is_css_style_element_type_attribute(element.type_attr.as_deref()) {
        return None;
    }
    let urls = document.inline_style_import_urls(native_node_id);
    (!urls.is_empty()).then_some(urls)
}

fn extract_css_import_urls(base_url: &Url, css_text: &str) -> Vec<Url> {
    moli_css_parse::stylesheet_import_urls_with_stylo(css_text, base_url)
}

/// Inert DOM adapters have no browsing context and select the ordinary default
/// screen explicitly. Executable adapters supply their actual Document device.
pub fn default_screen_media_query_matches(media: &str, quirks_mode: bool) -> bool {
    let viewport = moli_page_types::ViewportSurface::default();
    moli_css_parse::screen_media_query_matches(
        media,
        quirks_mode,
        (viewport.inner_width as f32, viewport.inner_height as f32),
        (viewport.screen_width as f32, viewport.screen_height as f32),
        viewport.device_pixel_ratio as f32,
    )
}

#[cfg(test)]
mod tests {
    use moli_dom::native::{DomHost, NativeDom};

    use super::{
        document_owned_blocking_stylesheet_candidate_for_node, extract_css_import_urls,
        stylesheet_link_disposition, stylesheet_preload_link_request,
    };

    #[test]
    fn parser_style_import_graph_deduplicates_network_identity() {
        let base = url::Url::parse("https://example.com/path/page.html").unwrap();
        let urls = extract_css_import_urls(
            &base,
            concat!(
                "@import '/shared.css#first';",
                "@import url('/shared.css#second') screen;",
                "@import url('/shared.css') all;",
                "@import 'other.css';",
            ),
        );
        assert_eq!(
            urls.iter().map(url::Url::as_str).collect::<Vec<_>>(),
            [
                "https://example.com/shared.css#first",
                "https://example.com/path/other.css",
            ]
        );
    }

    #[test]
    fn parser_style_import_graph_uses_css_grammar_and_supports_conditions() {
        let base = url::Url::parse("https://example.com/path/page.html").unwrap();
        let urls = extract_css_import_urls(
            &base,
            concat!(
                "/* @import 'comment.css'; */ @layer base;",
                "@import '/skipped.css' supports(unknown-property: impossible);",
                "@import url('/shar\\65 d.css#first');",
                "@import '/shared.css#second';",
                "@import url('/semi;colon.css') supports(display: block);",
                "div {} @import '/too-late.css';",
            ),
        );
        assert_eq!(
            urls.iter().map(url::Url::as_str).collect::<Vec<_>>(),
            [
                "https://example.com/shared.css#first",
                "https://example.com/semi;colon.css",
            ]
        );
    }

    #[test]
    fn stylesheet_media_lists_recognize_screen_and_all_members() {
        let document_url = url::Url::parse("https://example.com/page.html").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(document_url));
        let link = host.create_element("link");
        assert!(host.set_attribute(link, "rel", "stylesheet"));
        assert!(host.set_attribute(link, "href", "/style.css"));
        assert!(host.append_child(host.document_handle(), link));
        let node_id = moli_dom::NodeId::new(link.index());

        for (media, blocking) in [
            ("", true),
            ("screen", true),
            ("only screen", true),
            ("only all", true),
            ("not print", true),
            ("(width >= 768px)", true),
            ("(width > 99999px)", false),
            ("screen,print", true),
            ("print, screen", true),
            (" PRINT , ScReEn ", true),
            ("speech, ALL", true),
            ("print, /* screen media */ screen", true),
            (r"\73 creen,print", true),
            ("/* an empty media list */", true),
            ("print", false),
            ("print, speech", false),
            ("not screen, print", false),
            ("screen and (color), print", true),
            ("not all, screen", true),
            (",print", false),
            (r#""print,screen,speech""#, false),
            ("(unknown: print,screen,speech)", false),
        ] {
            assert!(host.set_attribute(link, "media", media));
            let disposition = stylesheet_link_disposition(&host, node_id)
                .expect("the connected stylesheet should retain its load operation");
            assert_eq!(disposition.is_blocking(), blocking, "media={media:?}");
        }
    }

    #[test]
    fn parser_created_style_imports_join_against_document_url() {
        let base_url = url::Url::parse("https://example.com/path/page.html").unwrap();
        let urls = extract_css_import_urls(
            &base_url,
            "@import url('/a.css'); @import \"b.css\" screen; body { color: red; }",
        );

        assert_eq!(
            urls,
            vec![
                url::Url::parse("https://example.com/a.css").unwrap(),
                url::Url::parse("https://example.com/path/b.css").unwrap(),
            ]
        );
    }

    #[test]
    fn style_disabled_content_attribute_does_not_suppress_parser_import_blocking() {
        let document_url = url::Url::parse("https://example.com/path/page.html").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(document_url));
        let style = host.create_parser_element_without_attributes(
            "style".to_owned(),
            "http://www.w3.org/1999/xhtml".to_owned(),
            None,
        );
        let text = host.create_text_node("@import url('theme.css');");
        assert!(host.set_attribute(style, "disabled", ""));
        assert!(host.append_child(style, text));
        assert!(host.append_child(host.document_handle(), style));

        let candidate = document_owned_blocking_stylesheet_candidate_for_node(
            &host,
            moli_dom::NodeId::new(style.index()),
        )
        .expect("the unsupported style content attribute must not disable import blocking");
        let super::DocumentOwnedBlockingStylesheetCandidate::ParserCreatedStyleImport {
            urls, ..
        } = candidate
        else {
            panic!("expected a parser-created style import candidate");
        };
        assert_eq!(
            urls,
            [url::Url::parse("https://example.com/path/theme.css").unwrap()]
        );
    }

    #[test]
    fn hidden_nonce_remains_part_of_stylesheet_request_identity() {
        let document_url = url::Url::parse("https://example.com/page.html").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(document_url));
        let link = host.create_element("link");
        assert!(host.set_attribute(link, "rel", "stylesheet"));
        assert!(host.set_attribute(link, "href", "/style.css"));
        assert!(host.set_attribute(link, "nonce", ""));
        assert!(host.set_cryptographic_nonce(link, Some("secret".to_owned())));
        assert!(host.append_child(host.document_handle(), link));

        let disposition = stylesheet_link_disposition(&host, moli_dom::NodeId::new(link.index()))
            .expect("the connected link should remain a stylesheet candidate");

        assert_eq!(disposition.options().nonce(), Some("secret"));
    }

    #[test]
    fn dynamic_stylesheet_link_loads_without_becoming_a_parser_script_blocker() {
        let document_url = url::Url::parse("https://example.com/page.html").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(document_url));
        let link = host.create_element("link");
        assert!(host.set_attribute(link, "rel", "stylesheet"));
        assert!(host.set_attribute(link, "href", "/style.css"));
        assert!(host.append_child(host.document_handle(), link));
        let node_id = moli_dom::NodeId::new(link.index());

        assert!(
            stylesheet_link_disposition(&host, node_id)
                .is_some_and(|disposition| disposition.is_blocking()),
            "a dynamic stylesheet still owns its normal load operation"
        );
        assert!(
            document_owned_blocking_stylesheet_candidate_for_node(&host, node_id).is_none(),
            "Chromium classifies a non-parser-created sheet as non-script-blocking"
        );
    }

    #[test]
    fn stylesheet_and_preload_queries_follow_the_current_owner_document() {
        let mut host = DomHost::from_dom(NativeDom::new_html(
            url::Url::parse("https://example.com/main/").unwrap(),
        ));
        let legacy = host.create_detached_html_document_with_url(
            url::Url::parse("https://example.com/legacy/").unwrap(),
        );
        host.set_document_character_set_for_handle(legacy, "windows-1252");
        let link = host.create_element("link");
        let id = moli_dom::NodeId::new(link.index());
        host.set_attribute(link, "href", "ß.css?q=ß#ß");
        host.set_attribute(link, "charset", "UTF-8");
        host.set_attribute(link, "as", "style");

        for (owner, expected) in [
            (legacy, "https://example.com/legacy/%C3%9F.css?q=%DF#%C3%9F"),
            (
                host.document_handle(),
                "https://example.com/main/%C3%9F.css?q=%C3%9F#%C3%9F",
            ),
        ] {
            assert!(host.append_child(owner, link));
            host.set_attribute(link, "rel", "stylesheet");
            assert_eq!(
                stylesheet_link_disposition(&host, id)
                    .unwrap()
                    .url()
                    .as_str(),
                expected
            );
            host.set_attribute(link, "rel", "preload");
            assert_eq!(
                stylesheet_preload_link_request(&host, id)
                    .unwrap()
                    .url()
                    .as_str(),
                expected
            );
            assert_eq!(
                super::connected_preload_like_link_url(&host, id)
                    .unwrap()
                    .as_str(),
                expected
            );
        }
    }

    #[test]
    fn style_preload_request_uses_stylesheet_identity_without_becoming_a_stylesheet_link() {
        let document_url = url::Url::parse("https://example.com/path/page.html").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(document_url));
        let link = host.create_element("link");
        assert!(host.set_attribute(link, "rel", "dns-prefetch PRELOAD"));
        assert!(host.set_attribute(link, "as", "STYLE"));
        assert!(host.set_attribute(link, "href", "theme.css#fragment"));
        assert!(host.set_attribute(link, "crossorigin", "anonymous"));
        assert!(host.set_attribute(link, "integrity", "sha256-test"));
        assert!(host.append_child(host.document_handle(), link));

        let node_id = moli_dom::NodeId::new(link.index());
        let request =
            stylesheet_preload_link_request(&host, node_id).expect("style preload request");

        assert_eq!(
            request.url().as_str(),
            "https://example.com/path/theme.css#fragment"
        );
        assert_eq!(request.options().cross_origin(), Some("anonymous"));
        assert_eq!(request.options().integrity(), Some("sha256-test"));
        assert!(host.set_attribute(link, "rel", "stylesheet"));
        let stylesheet = stylesheet_link_disposition(&host, node_id).expect("promoted stylesheet");
        assert_eq!(
            request.options().resource_key(request.url().clone()),
            stylesheet.options().resource_key(stylesheet.url().clone())
        );
        assert!(host.set_attribute(link, "rel", "preload"));
        assert!(
            stylesheet_link_disposition(&host, node_id).is_none(),
            "a preload client must not become a stylesheet install client"
        );
    }

    #[test]
    fn style_preload_request_rejects_disabled_or_unsupported_type_links() {
        let document_url = url::Url::parse("https://example.com/page.html").unwrap();
        let mut host = DomHost::from_dom(NativeDom::new_html(document_url));
        let link = host.create_element("link");
        assert!(host.set_attribute(link, "rel", "preload"));
        assert!(host.set_attribute(link, "as", "style"));
        assert!(host.set_attribute(link, "href", "/theme.css"));
        assert!(host.set_attribute(link, "disabled", ""));
        assert!(host.append_child(host.document_handle(), link));
        let node_id = moli_dom::NodeId::new(link.index());
        assert!(stylesheet_preload_link_request(&host, node_id).is_none());

        assert!(host.remove_attribute(link, "disabled"));
        assert!(host.set_attribute(link, "type", "text/plain"));
        assert!(stylesheet_preload_link_request(&host, node_id).is_none());

        for value in [
            "text/css; charset=UTF-8",
            "\tTEXT/CSS \r\n",
            "text/css;ignored",
        ] {
            assert!(host.set_attribute(link, "type", value));
            assert!(
                stylesheet_preload_link_request(&host, node_id).is_some(),
                "CSS preload MIME hint {value:?} must select the typed stylesheet owner"
            );
        }
        for value in [" ", "\u{a0}text/css", "text/css, text/css"] {
            assert!(host.set_attribute(link, "type", value));
            assert!(stylesheet_preload_link_request(&host, node_id).is_none());
        }
    }
}
