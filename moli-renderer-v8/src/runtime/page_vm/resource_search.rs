use std::{fmt::Debug, sync::Arc};

use anyhow::Result;
#[cfg(feature = "devtools")]
use moli_encoding::{
    decode_classic_script_source, decode_text_for_legacy_web, encoding_from_response_headers,
};
#[cfg(feature = "devtools")]
use moli_page_types::{
    SubresourceNetworkOutcome, SubresourceNetworkRecord, SubresourceResourceType,
};
#[cfg(feature = "devtools")]
use moli_web_mime::{
    effective_response_mime_essence, is_dom_parser_xml_mime, is_javascript_mime_essence,
    is_json_mime, is_text_mime_essence,
};
use url::Url;

#[cfg(feature = "devtools")]
use crate::runtime::RendererResourceOutcome;

#[cfg(feature = "devtools")]
use super::PageVm;

/// A document-scoped handle, also usable while its renderer is paused.
/// Ordinary navigations only remember an evictable HTTP cache reference.
#[cfg(feature = "molio")]
#[derive(Clone)]
pub struct ViewportDocumentSource(Arc<ViewportDocument>);

#[cfg(feature = "molio")]
struct ViewportDocument {
    url: Url,
    cache: Option<moli_http_cache::HttpCacheBodyRef>,
    // Only the inspected document owns the captured text. Browser handles
    // must not keep it alive after the last frontend leaves.
    capture: std::sync::Weak<std::sync::OnceLock<String>>,
}

#[cfg(feature = "molio")]
impl ViewportDocumentSource {
    pub(in crate::runtime) fn new(
        url: Url,
        cache: Option<moli_http_cache::HttpCacheBodyRef>,
        capture: Option<&Arc<std::sync::OnceLock<String>>>,
    ) -> Self {
        Self(Arc::new(ViewportDocument {
            url,
            cache,
            capture: capture.map(Arc::downgrade).unwrap_or_default(),
        }))
    }

    pub(in crate::runtime) fn matches(&self, url: &str) -> bool {
        resource_urls_match(self.0.url.as_str(), url)
    }

    /// Run on the body storage worker. Neither a cache miss nor an eviction
    /// should cause a network request or expose another navigation's source.
    pub fn read(&self, limit: usize) -> Result<Option<String>> {
        let ViewportDocument {
            url,
            cache,
            capture,
        } = self.0.as_ref();
        if let Some(capture) = capture.upgrade()
            && let Some(source) = capture.get()
        {
            return Ok((source.len() <= limit).then(|| source.clone()));
        }
        let Some(reference) = cache else {
            return Ok(None);
        };
        let Some(entry) = reference.read(limit)? else {
            return Ok(None);
        };
        if !resource_urls_match(&entry.metadata.final_url, url.as_str()) {
            return Ok(None);
        }
        let headers = &entry.metadata.headers;
        let mime = moli_web_mime::extract_response_mime_type(headers);
        let content_type = mime.as_ref().map(|record| record.essence());
        let source = crate::document_response_decoder::DecodedDocument::decode(
            &entry.body,
            mime.as_ref(),
            content_type.as_deref(),
            url,
            None,
        )
        .source;
        Ok((source.len() <= limit).then_some(source))
    }
}

#[derive(Debug, Clone)]
pub struct RendererResourceRequest {
    pub root_frame_id: String,
    pub frame_id: String,
    pub url: String,
    pub search: Option<RendererResourceSearch>,
    pub materialize_limit: usize,
}

#[derive(Debug, Clone)]
pub struct RendererResourceSearch {
    /// Text already retrieved by the browser's storage worker.
    pub content: Option<String>,
    pub query: String,
    pub case_sensitive: bool,
    pub is_regex: bool,
}

#[derive(Debug, Clone)]
pub struct RendererMainDocumentResource {
    pub frame_id: String,
    pub url: Url,
    pub document_mime: Option<Arc<moli_web_mime::MimeType>>,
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
impl PageVm {
    pub(crate) fn read_resource(
        &mut self,
        mut request: RendererResourceRequest,
    ) -> Result<RendererResourceOutcome> {
        // A resource can finish before the adapter consumes the Page snapshot.
        self.drain_network_output_into_report();
        let resource = match request
            .search
            .as_mut()
            .and_then(|search| search.content.take())
        {
            Some(content) => RendererResourceOutcome::text(content),
            None => self.select_resource(&request),
        };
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
impl RendererMainDocumentResource {
    pub fn matches(&self, request: &RendererResourceRequest) -> bool {
        self.frame_id == request.frame_id && resource_urls_match(self.url.as_str(), &request.url)
    }

    /// The immutable response may be file-backed. Read it on a storage worker.
    pub fn read(self, materialize_limit: usize) -> RendererResourceOutcome {
        let Some(body) = self.body.as_ref() else {
            return RendererResourceOutcome::ContentUnavailable;
        };
        let Ok(bytes) = body.read_bytes(materialize_limit) else {
            return RendererResourceOutcome::ContentUnavailable;
        };
        if bytes.len() > materialize_limit || !resource_has_content(bytes.len(), self.from_cache) {
            return RendererResourceOutcome::ContentUnavailable;
        }
        decode_document_resource(&bytes, self.document_mime.as_deref(), &self.url)
    }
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
    let Ok(bytes) = response_body.materialize_page_resource() else {
        return RendererResourceOutcome::ContentUnavailable;
    };
    decode_resource_content(&bytes, response_headers, record.resource_type())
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
fn decode_document_resource(
    bytes: &[u8],
    mime: Option<&moli_web_mime::MimeType>,
    url: &Url,
) -> RendererResourceOutcome {
    let content_type = mime.map(|record| record.essence());
    if content_type
        .as_deref()
        .is_some_and(moli_web_mime::is_binary_navigation_mime_type)
    {
        return RendererResourceOutcome::Content {
            content: moli_base64::encode(bytes),
            base64_encoded: true,
        };
    }
    let document = crate::document_response_decoder::DecodedDocument::decode(
        bytes,
        mime,
        content_type.as_deref(),
        url,
        None,
    );
    RendererResourceOutcome::text(document.source)
}

#[cfg(feature = "devtools")]
fn decode_resource_content(
    bytes: &[u8],
    headers: &[(String, Vec<u8>)],
    kind: SubresourceResourceType,
) -> RendererResourceOutcome {
    let mime = effective_response_mime_essence(headers, None).unwrap_or_default();
    if matches!(kind, SubresourceResourceType::Script) || is_javascript_mime_essence(&mime) {
        return RendererResourceOutcome::text(decode_classic_script_source(
            bytes, headers, None, None,
        ));
    }
    let response_charset = encoding_from_response_headers(headers).map(|encoding| encoding.name());
    if matches!(kind, SubresourceResourceType::Stylesheet)
        || is_dom_parser_xml_mime(&mime)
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

    fn read_document(bytes: &[u8], headers: &[(String, Vec<u8>)]) -> RendererResourceOutcome {
        decode_document_resource(
            bytes,
            moli_web_mime::extract_response_mime_type(headers).as_ref(),
            &Url::parse("https://example.test/").unwrap(),
        )
    }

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
    fn undeclared_html_uses_the_document_decoder_for_resource_reads() {
        let headers = [("Content-Type".to_owned(), b"text/html".to_vec())];
        for fields in [&headers[..], &[]] {
            assert_eq!(
                read_document(b"<p>caf\xe9 \x80</p>", fields),
                RendererResourceOutcome::text("<p>café €</p>".into()),
            );
        }
    }

    #[test]
    fn html_resource_decoding_observes_declared_charset() {
        let headers: Vec<(String, Vec<u8>)> = vec![(
            "content-type".to_owned(),
            b"text/html; charset=windows-1252".to_vec(),
        )];
        assert_eq!(
            read_document(b"<p>\x80</p>", &headers),
            RendererResourceOutcome::text("<p>\u{20ac}</p>".into())
        );
    }

    #[test]
    fn xml_source_uses_the_selected_mime_and_declaration_before_parser_diagnostics() {
        let headers = [
            (
                "Content-Type".to_owned(),
                b"application/octet-stream".to_vec(),
            ),
            ("Content-Type".to_owned(), b"image/svg+xml".to_vec()),
        ];
        let source = b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><svg>caf\xe9</svg>";
        assert_eq!(
            read_document(source, &headers),
            RendererResourceOutcome::text(
                r#"<?xml version="1.0" encoding="windows-1252"?><svg>café</svg>"#.into()
            )
        );
        assert_eq!(
            read_document(b"<svg>\xff</svg>", &headers),
            RendererResourceOutcome::text("<svg>\u{fffd}</svg>".into())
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
                SubresourceResourceType::Stylesheet,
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
                SubresourceResourceType::Image,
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
