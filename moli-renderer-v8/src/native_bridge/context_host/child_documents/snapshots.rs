use super::super::{ChildBrowsingContextBootstrap, ChildBrowsingContextSnapshot, PageScriptHost};
use crate::document_response_decoder::decode_document_response;
use crate::document_runtime::{DocumentPolicyContainer, DomHandle};
use crate::network_host::LocalUrlAccess;
use moli_web_mime::{
    is_html_document_mime, resource_mime_essence_for_url, response_document_content_type,
};
use url::Url;

impl PageScriptHost {
    pub(in crate::native_bridge::context_host) fn apply_page_csp_bypass_to_child_snapshot(
        &self,
        mut snapshot: ChildBrowsingContextSnapshot,
    ) -> ChildBrowsingContextSnapshot {
        if self.bypass_content_security_policy() {
            snapshot
                .policy_container
                .clear_content_security_policy_for_bypass();
        }
        snapshot
    }

    pub(crate) fn materialize_local_child_snapshot_for_navigation_url(
        &self,
        handle: DomHandle,
        url: &Url,
    ) -> Option<ChildBrowsingContextSnapshot> {
        let loader = self
            .owner_dispatch_scope_for_node(handle)
            .and_then(|scope| self.document_resource_loader_for_dispatch_scope(scope));
        let key = loader
            .as_ref()
            .and_then(|loader| loader.request_client().object_url_access_key());
        let mut snapshot = self.materialize_local_child_snapshot_for_url(
            url,
            Some(handle),
            LocalUrlAccess::Resource(key),
        )?;
        if ChildBrowsingContextBootstrap::Url(url.clone()).content_security_policy_inherited() {
            snapshot.policy_container =
                self.initial_child_about_blank_policy_container_from_parent(handle);
        }
        let snapshot = self.apply_page_csp_bypass_to_child_snapshot(snapshot);
        if moli_url::is_about_blank(&snapshot.url) {
            Some(snapshot.with_fallback_base_url(self.document_base_url_for_child_context(handle)))
        } else {
            Some(snapshot)
        }
    }

    pub(crate) fn materialize_local_child_snapshot_for_url(
        &self,
        url: &Url,
        owner: Option<DomHandle>,
        access: LocalUrlAccess<'_>,
    ) -> Option<ChildBrowsingContextSnapshot> {
        match url.scheme() {
            "about" if url.path() == "blank" => Some(ChildBrowsingContextSnapshot::html(
                url.clone(),
                "<!DOCTYPE html><html><head></head><body></body></html>".into(),
            )),
            "http" | "https" => None,
            "blob" | "data" => access.resolve(url, "GET")?.ok().and_then(|response| {
                let head = response.head();
                let content_type = child_document_content_type_from_headers(&head.headers);
                if url.scheme() == "blob"
                    && content_type
                        .as_deref()
                        .is_some_and(|mime| !is_html_document_mime(mime))
                {
                    return None;
                }
                let policy_container = DocumentPolicyContainer::from_navigation_response_headers(
                    &head.headers,
                    &head.final_url,
                );
                let encoding_context = owner
                    .map(|handle| self.child_document_encoding_context(handle))
                    .unwrap_or_default();
                let fallback = encoding_context.fallback_encoding(
                    &head.final_url,
                    content_type.as_deref(),
                    policy_container.sandbox.forces_opaque_origin,
                );
                let (body, character_set) = decode_document_response(
                    response.body_bytes(),
                    &head.headers,
                    content_type.as_deref(),
                    &head.final_url,
                    fallback,
                );
                Some(
                    ChildBrowsingContextSnapshot::with_character_set(
                        head.final_url,
                        body,
                        content_type,
                        character_set,
                    )
                    .with_policy_container(policy_container),
                )
            }),
            _ => None,
        }
    }

    pub(in crate::native_bridge::context_host) fn materialize_local_child_snapshot_for_bootstrap(
        &self,
        handle: DomHandle,
        bootstrap: &ChildBrowsingContextBootstrap,
    ) -> Option<ChildBrowsingContextSnapshot> {
        match bootstrap {
            ChildBrowsingContextBootstrap::AboutBlank => {
                let policy_container =
                    self.initial_child_about_blank_policy_container_from_parent(handle);
                Some(
                    self.apply_page_csp_bypass_to_child_snapshot(
                        ChildBrowsingContextSnapshot::about_blank(
                            self.document_base_url_for_child_context(handle),
                        )
                        .with_policy_container(policy_container),
                    ),
                )
            }
            ChildBrowsingContextBootstrap::Srcdoc { base_url, markup } => {
                let inherited = self.initial_child_about_blank_policy_container_from_parent(handle);
                let mut snapshot =
                    ChildBrowsingContextSnapshot::srcdoc(base_url.clone(), markup.clone());
                snapshot.policy_container.response_content_security_policies =
                    inherited.response_content_security_policies;
                snapshot
                    .policy_container
                    .response_content_security_report_only_policies =
                    inherited.response_content_security_report_only_policies;
                snapshot
                    .policy_container
                    .content_security_reporting_endpoints =
                    inherited.content_security_reporting_endpoints;
                Some(self.apply_page_csp_bypass_to_child_snapshot(snapshot))
            }
            ChildBrowsingContextBootstrap::Url(url) => {
                self.materialize_local_child_snapshot_for_navigation_url(handle, url)
            }
            ChildBrowsingContextBootstrap::Request(_) => None,
        }
    }
}

pub(in crate::native_bridge::context_host) fn child_document_content_type_from_headers(
    headers: &[(String, Vec<u8>)],
) -> Option<String> {
    response_document_content_type(headers)
}

pub(in crate::native_bridge::context_host) fn child_document_content_type_for_url(
    url: &Url,
) -> Option<String> {
    resource_mime_essence_for_url(url.as_str(), url.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_document_content_type_routes_through_web_mime_helpers() {
        let headers: Vec<(String, Vec<u8>)> = vec![
            ("content-type".to_owned(), b"text/plain".to_vec()),
            (
                "Content-Type".to_owned(),
                b" Image/SVG+XML ; charset=utf-8 ".to_vec(),
            ),
        ];
        assert_eq!(
            child_document_content_type_from_headers(&headers).as_deref(),
            Some("image/svg+xml")
        );
        assert_eq!(
            child_document_content_type_from_headers(&[("Content-Type".to_owned(), b" ".to_vec())]),
            None
        );
        assert_eq!(
            child_document_content_type_for_url(
                &Url::parse("https://example.test/frame.PNG").unwrap()
            )
            .as_deref(),
            Some("image/png")
        );
        assert_eq!(
            child_document_content_type_for_url(
                &Url::parse("data:Image/SVG+XML,<svg></svg>").unwrap()
            )
            .as_deref(),
            Some("image/svg+xml")
        );
        let data_url = Url::parse("data:font/woff2;base64,AA==").unwrap();
        assert_eq!(
            child_document_content_type_for_url(&data_url).as_deref(),
            Some("font/woff2")
        );
        let video_url = Url::parse("https://example.test/media/clip.WEBM").unwrap();
        assert_eq!(
            child_document_content_type_for_url(&video_url).as_deref(),
            Some("video/webm")
        );
        assert_eq!(
            child_document_content_type_for_url(
                &Url::parse("https://example.test/frame.json").unwrap()
            ),
            None
        );
    }
}
