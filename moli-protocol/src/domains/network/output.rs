use moli_cookie_jar::StoredCookieQueryReport;
use moli_core::page::{
    PendingSubresourceFetchInfo, SubresourceNetworkRequestHandle, SubresourceRequestInitiatorType,
    SubresourceResourceType,
};
use serde_json::Value;
use url::Url;

use crate::automation::DevToolsNetworkInterceptId;
use crate::conn::PendingSubresourceFetchRequest;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TargetSubresourceFetchPauseOutput {
    network_output: TargetSubresourceFetchPauseNetworkOutput,
    fetch: Option<TargetSubresourceFetchPause>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TargetSubresourceFetchPause {
    pub(crate) session_id: Option<String>,
    pub(crate) request_id: String,
    pub(crate) pending: PendingSubresourceFetchRequest,
    pub(crate) payload: Value,
}

impl TargetSubresourceFetchPauseOutput {
    pub(crate) fn new(
        network_output: TargetSubresourceFetchPauseNetworkOutput,
        fetch_event_session_id: Option<String>,
        fetch_request_id: String,
        pending_fetch_request: PendingSubresourceFetchRequest,
        fetch_payload: Value,
    ) -> Self {
        Self {
            network_output,
            fetch: Some(TargetSubresourceFetchPause {
                session_id: fetch_event_session_id,
                request_id: fetch_request_id,
                pending: pending_fetch_request,
                payload: fetch_payload,
            }),
        }
    }

    pub(crate) fn network_only(network_output: TargetSubresourceFetchPauseNetworkOutput) -> Self {
        Self {
            network_output,
            fetch: None,
        }
    }

    pub(crate) fn network_output(&self) -> &TargetSubresourceFetchPauseNetworkOutput {
        &self.network_output
    }

    pub(crate) fn into_fetch_event_parts(self) -> Option<TargetSubresourceFetchPause> {
        self.fetch
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TargetSubresourceFetchPauseNetworkOutput {
    observe_network: bool,
    network_request_id: String,
    request_handle: Option<SubresourceNetworkRequestHandle>,
    frame_id: String,
    loader_id: String,
    timestamp: f64,
    document_url: Url,
    request_url: Url,
    method: String,
    request_headers: Vec<(String, String)>,
    request_body: Option<String>,
    request_body_bytes: Option<bytes::Bytes>,
    load_metadata: Option<moli_fetch::RequestLoadMetadata>,
    resource_type: SubresourceResourceType,
    request_initiator_type: SubresourceRequestInitiatorType,
    request_cookie_report: Option<StoredCookieQueryReport>,
    blocked_intercepts: Vec<DevToolsNetworkInterceptId>,
    fetch_request_id: Option<String>,
    child_document: Option<moli_core::page::ChildDocumentFetchRequest>,
    redirect: Option<moli_page_types::NavigationRedirect>,
}

impl TargetSubresourceFetchPauseNetworkOutput {
    pub(crate) fn from_pending_fetch_info(
        network_request_id: String,
        frame_id: String,
        loader_id: String,
        timestamp: f64,
        document_url: Url,
        info: &PendingSubresourceFetchInfo,
    ) -> Self {
        Self {
            observe_network: true,
            network_request_id,
            request_handle: info.network_request_handle,
            frame_id,
            loader_id,
            timestamp,
            document_url,
            request_url: info.url.clone(),
            method: info.method.clone(),
            request_headers: info.request_headers.to_byte_strings(),
            request_body: info.request_body.clone(),
            request_body_bytes: info.request_body_bytes.clone(),
            load_metadata: info.load_metadata,
            resource_type: info.resource_type,
            request_initiator_type: SubresourceRequestInitiatorType::Script,
            request_cookie_report: info.request_cookie_report.clone(),
            blocked_intercepts: Vec::new(),
            fetch_request_id: None,
            child_document: None,
            redirect: None,
        }
    }

    pub(crate) fn with_network_observation(mut self, observe: bool) -> Self {
        self.observe_network = observe;
        self
    }
    pub(crate) fn observes_network(&self) -> bool {
        self.observe_network
    }
    pub(crate) fn with_redirect(
        mut self,
        redirect: Option<moli_page_types::NavigationRedirect>,
    ) -> Self {
        self.redirect = redirect;
        self
    }

    pub(crate) fn with_request_initiator_type(
        mut self,
        initiator: SubresourceRequestInitiatorType,
    ) -> Self {
        self.request_initiator_type = initiator;
        self
    }

    pub(crate) fn request_initiator_type(&self) -> SubresourceRequestInitiatorType {
        self.request_initiator_type
    }

    pub(crate) fn redirect(&self) -> Option<&moli_page_types::NavigationRedirect> {
        self.redirect.as_ref().or_else(|| {
            self.child_document
                .as_ref()
                .and_then(|document| document.redirect.as_ref())
        })
    }

    pub(crate) fn with_child_document(
        mut self,
        child_document: Option<moli_core::page::ChildDocumentFetchRequest>,
    ) -> Self {
        self.child_document = child_document;
        self
    }

    pub(crate) fn child_document(&self) -> Option<&moli_core::page::ChildDocumentFetchRequest> {
        self.child_document.as_ref()
    }

    pub(crate) fn with_blocked_intercepts(
        mut self,
        blocked_intercepts: Vec<DevToolsNetworkInterceptId>,
    ) -> Self {
        self.blocked_intercepts = blocked_intercepts;
        self
    }

    pub(crate) fn with_fetch_request_id(mut self, fetch_request_id: String) -> Self {
        self.fetch_request_id = Some(fetch_request_id);
        self
    }

    pub(crate) fn network_request_id(&self) -> &str {
        &self.network_request_id
    }

    pub(crate) fn request_handle(&self) -> Option<SubresourceNetworkRequestHandle> {
        self.request_handle
    }

    pub(crate) fn frame_id(&self) -> &str {
        &self.frame_id
    }

    pub(crate) fn loader_id(&self) -> &str {
        &self.loader_id
    }

    pub(crate) fn timestamp(&self) -> f64 {
        self.timestamp
    }

    pub(crate) fn document_url(&self) -> &Url {
        &self.document_url
    }

    pub(crate) fn request_url(&self) -> &Url {
        &self.request_url
    }

    pub(crate) fn method(&self) -> &str {
        &self.method
    }

    pub(crate) fn request_headers(&self) -> &[(String, String)] {
        &self.request_headers
    }

    pub(crate) fn load_metadata(&self) -> Option<moli_fetch::RequestLoadMetadata> {
        self.load_metadata
    }

    pub(crate) fn request_body(&self) -> Option<&str> {
        self.request_body.as_deref()
    }

    pub(crate) fn request_body_bytes(&self) -> Option<&bytes::Bytes> {
        self.request_body_bytes.as_ref()
    }

    pub(crate) fn resource_type(&self) -> SubresourceResourceType {
        self.resource_type
    }

    pub(crate) fn request_cookie_report(&self) -> Option<&StoredCookieQueryReport> {
        self.request_cookie_report.as_ref()
    }

    pub(crate) fn blocked_intercepts(&self) -> &[DevToolsNetworkInterceptId] {
        &self.blocked_intercepts
    }

    pub(crate) fn fetch_request_id(&self) -> Option<&str> {
        self.fetch_request_id.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use moli_core::page::{
        PendingSubresourceFetchInfo, SubresourceNetworkRequestHandle, SubresourceResourceType,
    };
    use url::Url;

    use super::TargetSubresourceFetchPauseNetworkOutput;

    fn pending_fetch_info(url: &str) -> PendingSubresourceFetchInfo {
        PendingSubresourceFetchInfo {
            load_metadata: None,
            internal_id: 7,
            network_request_handle: Some(SubresourceNetworkRequestHandle::new(17)),
            frame_id: Some("FRAME-1".to_owned()),
            document_url: Url::parse("https://example.com/page")
                .expect("document URL should parse"),
            url: Url::parse(url).expect("request URL should parse"),
            websocket_socket_id: None,
            method: "POST".to_owned(),
            request_headers: vec![("content-type".to_owned(), "text/plain".to_owned())].into(),
            request_body: Some("payload".to_owned()),
            request_body_bytes: Some(bytes::Bytes::from(b"payload".to_vec())),
            resource_type: SubresourceResourceType::Fetch,
            request_cookie_report: None,
        }
    }

    #[test]
    fn fetch_pause_network_output_owns_initial_request_snapshot() {
        let info = pending_fetch_info("https://example.com/api");
        let output = TargetSubresourceFetchPauseNetworkOutput::from_pending_fetch_info(
            "REQ-7".to_owned(),
            "FRAME-OVERRIDE".to_owned(),
            "LOADER-1".to_owned(),
            123.5,
            Url::parse("https://example.com/override").expect("document URL should parse"),
            &info,
        );

        assert_eq!(output.network_request_id(), "REQ-7");
        assert_eq!(
            output.request_handle,
            Some(SubresourceNetworkRequestHandle::new(17))
        );
        assert_eq!(output.frame_id(), "FRAME-OVERRIDE");
        assert_eq!(output.loader_id(), "LOADER-1");
        assert_eq!(output.timestamp(), 123.5);
        assert_eq!(
            output.document_url().as_str(),
            "https://example.com/override"
        );
        assert_eq!(output.request_url().as_str(), "https://example.com/api");
        assert_eq!(output.method(), "POST");
        assert_eq!(
            output.request_headers(),
            &[("content-type".to_owned(), "text/plain".to_owned())]
        );
        assert_eq!(output.request_body(), Some("payload"));
        assert_eq!(
            output.request_body_bytes().unwrap().as_ptr(),
            info.request_body_bytes.as_ref().unwrap().as_ptr(),
            "the pause output must share the original upload allocation"
        );
        assert_eq!(output.resource_type(), SubresourceResourceType::Fetch);
        assert!(output.request_cookie_report().is_none());
    }
}
