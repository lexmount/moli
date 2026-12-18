use std::{fmt::Debug, sync::Arc};

use anyhow::Result;
#[cfg(feature = "devtools")]
use moli_encoding::{
    decode_classic_script_source, decode_html_document_with_fallback, decode_text_for_legacy_web,
    encoding_from_response_headers,
};
#[cfg(feature = "devtools")]
use moli_page_types::{
    SubresourceNetworkOutcome, SubresourceNetworkRecord, SubresourceResourceType,
};
#[cfg(feature = "devtools")]
use moli_web_mime::{
    effective_response_mime_essence, is_dom_parser_xml_mime, is_html_document_mime,
    is_javascript_mime_essence, is_json_mime, is_text_mime_essence,
};
use url::Url;

#[cfg(feature = "devtools")]
use crate::runtime::RendererResourceOutcome;

#[cfg(feature = "devtools")]
use super::PageVm;

/// One native navigation's decoded response. The binding can be adopted
/// before EOF. Once published, the source can be read without entering V8.
#[cfg(feature = "molio")]
#[derive(Clone, Default)]
pub(in crate::runtime) struct ViewportDocumentSource(Arc<std::sync::OnceLock<(Url, String)>>);

#[cfg(feature = "molio")]
impl ViewportDocumentSource {
    pub(in crate::runtime) fn publish(&self, url: Url, source: String) {
        let _ = self.0.set((url, source));
    }

    pub(in crate::runtime) fn get(&self, url: &str) -> Option<&str> {
        let (original, text) = self.0.get()?;
        resource_urls_match(original.as_str(), url).then_some(text.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct RendererResourceRequest {
    pub root_frame_id: String,
    pub frame_id: String,
    pub url: String,
    pub search: Option<RendererResourceSearch>,
    pub materialize_limit: usize,
    pub main_document: Option<RendererMainDocumentResource>,
}

#[derive(Debug, Clone)]
pub struct RendererResourceSearch {
    pub query: String,
    pub case_sensitive: bool,
    pub is_regex: bool,
}

#[derive(Debug, Clone)]
pub struct RendererMainDocumentResource {
    pub frame_id: String,
    pub url: Url,
    pub response_headers: Vec<(String, Vec<u8>)>,
    pub from_cache: bool,
    pub body: Option<Arc<dyn RendererResourceContentBody>>,
}

/// Immutable original response bytes retained by the browser network owner.
/// Implementations must enforce the limit before materializing the body.
pub trait RendererResourceContentBody: Debug + Send + Sync {
    fn read_bytes(&self, materialize_limit: usize) -> Result<Vec<u8>>;
}

#[cfg(feature = "devtools")]
impl RendererResourceOutcome {
    pub(crate) fn text(content: String) -> Self {
        Self::Content {
            content,
            base64_encoded: false,
        }
    }
}

#[cfg(feature = "devtools")]
#[derive(Clone, Copy)]
enum ResourceContentKind {
    MainDocument,
    Subresource(SubresourceResourceType),
}

#[cfg(feature = "devtools")]
impl PageVm {
    pub(crate) fn read_resource(
        &mut self,
        request: RendererResourceRequest,
    ) -> Result<RendererResourceOutcome> {
        // A resource can finish before the adapter consumes the Page snapshot.
        self.drain_network_output_into_report();
        let resource = self.select_resource(&request);
        match (resource, request.search) {
            (RendererResourceOutcome::Content { content, .. }, Some(search)) => Ok(
                RendererResourceOutcome::Matches(self.vm_mut().search_text_by_lines(
                    &content,
                    &search.query,
                    search.case_sensitive,
                    search.is_regex,
                )?),
            ),
            (outcome, _) => Ok(outcome),
        }
    }

    fn select_resource(&self, request: &RendererResourceRequest) -> RendererResourceOutcome {
        let root_frame = request.frame_id == request.root_frame_id;
        if !root_frame {
            let outcome = self.vm().child_frame_resource(
                &request.frame_id,
                &request.url,
                request.materialize_limit,
            );
            if !matches!(outcome, RendererResourceOutcome::ResourceNotFound) {
                return outcome;
            }
        } else if let Some(resource) = request.main_document.as_ref()
            && resource.frame_id == request.frame_id
            && resource_urls_match(resource.url.as_str(), &request.url)
        {
            return select_main_document(resource, request.materialize_limit);
        }

        #[cfg(feature = "molio")]
        if root_frame
            && let Some(document) = &self.devtools.viewport_document_source
            && let Some(source) = document.get(&request.url)
        {
            if source.len() > request.materialize_limit {
                return RendererResourceOutcome::ContentUnavailable;
            }
            return RendererResourceOutcome::text(source.to_owned());
        }

        select_subresource(
            self.report.subresource_network_records(),
            &request.frame_id,
            root_frame,
            &request.url,
            request.materialize_limit,
        )
    }
}

#[cfg(feature = "devtools")]
fn select_main_document(
    resource: &RendererMainDocumentResource,
    materialize_limit: usize,
) -> RendererResourceOutcome {
    let Some(body) = resource.body.as_ref() else {
        return RendererResourceOutcome::ContentUnavailable;
    };
    let Ok(bytes) = body.read_bytes(materialize_limit) else {
        return RendererResourceOutcome::ContentUnavailable;
    };
    if bytes.len() > materialize_limit || !resource_has_content(bytes.len(), resource.from_cache) {
        return RendererResourceOutcome::ContentUnavailable;
    }
    decode_resource_content(
        &bytes,
        &resource.response_headers,
        ResourceContentKind::MainDocument,
    )
}

#[cfg(feature = "devtools")]
fn select_subresource(
    records: &[SubresourceNetworkRecord],
    frame_id: &str,
    root_frame: bool,
    requested_url: &str,
    materialize_limit: usize,
) -> RendererResourceOutcome {
    let record = records.iter().rev().find(|record| {
        resource_belongs_to_frame(record, frame_id, root_frame)
            && subresource_url_matches(record, requested_url)
    });
    let Some(record) = record else {
        return RendererResourceOutcome::ResourceNotFound;
    };
    let SubresourceNetworkOutcome::Success {
        response_headers,
        response_body,
        ..
    } = record.outcome()
    else {
        return RendererResourceOutcome::ContentUnavailable;
    };
    if !resource_has_content(response_body.len(), record.from_cache())
        || response_body.len() > materialize_limit
    {
        return RendererResourceOutcome::ContentUnavailable;
    }
    let Ok(bytes) = response_body.materialize_bytes() else {
        return RendererResourceOutcome::ContentUnavailable;
    };
    decode_resource_content(
        &bytes,
        response_headers,
        ResourceContentKind::Subresource(record.resource_type()),
    )
}

#[cfg(feature = "devtools")]
fn resource_has_content(body_len: usize, from_cache: bool) -> bool {
    body_len != 0 || from_cache
}

#[cfg(feature = "devtools")]
fn resource_belongs_to_frame(
    record: &SubresourceNetworkRecord,
    frame_id: &str,
    root_frame: bool,
) -> bool {
    record.frame_id() == Some(frame_id) || (root_frame && record.frame_id().is_none())
}

#[cfg(feature = "devtools")]
fn subresource_url_matches(record: &SubresourceNetworkRecord, requested_url: &str) -> bool {
    if resource_urls_match(record.url().as_str(), requested_url) {
        return true;
    }
    match record.outcome() {
        SubresourceNetworkOutcome::Success { final_url, .. } => {
            resource_urls_match(final_url.as_str(), requested_url)
        }
        SubresourceNetworkOutcome::Failure { .. } => false,
    }
}

#[cfg(feature = "devtools")]
fn decode_resource_content(
    bytes: &[u8],
    headers: &[(String, Vec<u8>)],
    kind: ResourceContentKind,
) -> RendererResourceOutcome {
    let mime = effective_response_mime_essence(headers, None).unwrap_or_default();
    if matches!(kind, ResourceContentKind::MainDocument)
        && (mime.is_empty() || is_html_document_mime(&mime))
    {
        return RendererResourceOutcome::text(
            decode_html_document_with_fallback(bytes, headers, Some("utf-8")).0,
        );
    }
    if matches!(
        kind,
        ResourceContentKind::Subresource(SubresourceResourceType::Script)
    ) || is_javascript_mime_essence(&mime)
    {
        return RendererResourceOutcome::text(decode_classic_script_source(
            bytes, headers, None, None,
        ));
    }
    let response_charset = encoding_from_response_headers(headers).map(|encoding| encoding.name());
    if matches!(
        kind,
        ResourceContentKind::Subresource(SubresourceResourceType::Stylesheet)
    ) || is_dom_parser_xml_mime(&mime)
        || is_json_mime(&mime)
    {
        return RendererResourceOutcome::text(decode_text_for_legacy_web(bytes, response_charset));
    }
    if is_text_mime_essence(&mime) {
        return RendererResourceOutcome::text(decode_text_for_legacy_web(
            bytes,
            response_charset.or(Some("windows-1252")),
        ));
    }
    RendererResourceOutcome::Content {
        content: moli_base64::encode(bytes),
        base64_encoded: true,
    }
}

#[cfg(feature = "devtools")]
fn resource_urls_match(left: &str, right: &str) -> bool {
    match (url_without_fragment(left), url_without_fragment(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

#[cfg(feature = "devtools")]
fn url_without_fragment(value: &str) -> Option<Url> {
    Url::parse(value).ok().map(|mut url| {
        url.set_fragment(None);
        url
    })
}

#[cfg(all(test, feature = "devtools"))]
mod tests {
    use super::*;

    #[test]
    fn resource_url_identity_ignores_fragments() {
        assert!(resource_urls_match(
            "https://example.test/page#one",
            "https://example.test/page#two"
        ));
        assert!(!resource_urls_match(
            "https://example.test/page",
            "https://example.test/other"
        ));
    }

    #[test]
    fn html_resource_decoding_observes_declared_charset() {
        let headers: Vec<(String, Vec<u8>)> = vec![(
            "content-type".to_owned(),
            b"text/html; charset=windows-1252".to_vec(),
        )];
        assert_eq!(
            decode_resource_content(b"<p>\x80</p>", &headers, ResourceContentKind::MainDocument,),
            RendererResourceOutcome::text("<p>\u{20ac}</p>".into())
        );
    }

    #[test]
    fn stylesheet_resource_rejects_invalid_response_charset_whitespace() {
        let headers: Vec<(String, Vec<u8>)> = vec![(
            "content-type".to_owned(),
            b"text/css; charset=\nshift_jis".to_vec(),
        )];

        assert_eq!(
            decode_resource_content(
                "body::after { content: '目次'; }".as_bytes(),
                &headers,
                ResourceContentKind::Subresource(SubresourceResourceType::Stylesheet),
            ),
            RendererResourceOutcome::text("body::after { content: '目次'; }".into())
        );
    }

    #[test]
    fn binary_resource_searches_chromium_style_base64_content() {
        assert_eq!(
            decode_resource_content(
                &[0, 255],
                &[(
                    "content-type".to_owned(),
                    b"application/octet-stream".to_vec(),
                )],
                ResourceContentKind::Subresource(SubresourceResourceType::Image),
            ),
            RendererResourceOutcome::Content {
                content: "AP8=".into(),
                base64_encoded: true
            }
        );
    }

    #[test]
    fn uncached_empty_resource_is_unavailable_but_cached_empty_resource_is_searchable() {
        assert!(!resource_has_content(0, false));
        assert!(resource_has_content(0, true));
        assert!(resource_has_content(1, false));
    }
}
