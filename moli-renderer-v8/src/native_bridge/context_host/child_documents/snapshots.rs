use super::super::{ChildBrowsingContextBootstrap, ChildBrowsingContextSnapshot, PageScriptHost};
use super::encoding::ChildDocumentEncodingContext;
use crate::document_response_decoder::DecodedDocument;
use crate::document_runtime::{DocumentPolicyContainer, DomHandle};
use crate::network_host::LocalUrlAccess;
use moli_page_types::navigation::NavigationOutcome;
use moli_web_mime::resource_mime_essence_for_url;
use url::Url;

/// A read-only snapshot lookup must never start a download. Only a live
/// navigation can deliver the response after checking its initiator's policy.
pub(in crate::native_bridge::context_host) enum LocalChildNavigationAbort {
    Download(Box<crate::runtime::RendererPendingDownloadResponse>),
    Ignore,
}

type LocalSnapshot = Result<Option<ChildBrowsingContextSnapshot>, LocalChildNavigationAbort>;

pub(super) fn decode_child_document(
    bytes: &[u8],
    head: &moli_fetch::ResponseHead,
    url: &Url,
    context: &ChildDocumentEncodingContext,
    policy: &DocumentPolicyContainer,
) -> (DecodedDocument, Option<String>) {
    let mime = head.network_metadata.document_mime(&head.headers);
    let content_type = mime
        .as_ref()
        .map(|mime| mime.essence())
        .or_else(|| child_document_content_type_for_url(url));
    let fallback = context.fallback_encoding(
        url,
        content_type.as_deref(),
        policy.sandbox.forces_opaque_origin,
    );
    let document = DecodedDocument::decode(
        bytes,
        mime.as_deref(),
        content_type.as_deref(),
        url,
        fallback,
    );
    (document, content_type)
}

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
        self.local_child_navigation(handle, url).ok().flatten()
    }

    fn local_child_navigation(&self, handle: DomHandle, url: &Url) -> LocalSnapshot {
        let loader = self
            .owner_dispatch_scope_for_node(handle)
            .and_then(|scope| self.document_resource_loader_for_dispatch_scope(scope));
        let key = loader
            .as_ref()
            .and_then(|loader| loader.request_client().object_url_access_key());
        let Some(mut snapshot) =
            self.local_child_snapshot(url, Some(handle), LocalUrlAccess::Resource(key))?
        else {
            return Ok(None);
        };
        if ChildBrowsingContextBootstrap::Url(url.clone()).content_security_policy_inherited() {
            snapshot.policy_container = self.inherited_child_policy_container(handle);
        }
        let mut snapshot = self.apply_page_csp_bypass_to_child_snapshot(snapshot);
        if moli_url::is_about_blank(&snapshot.url) {
            snapshot =
                snapshot.with_fallback_base_url(self.document_base_url_for_child_context(handle));
        }
        Ok(Some(snapshot))
    }

    pub(crate) fn materialize_local_child_snapshot_for_url(
        &self,
        url: &Url,
        owner: Option<DomHandle>,
        access: LocalUrlAccess<'_>,
    ) -> Option<ChildBrowsingContextSnapshot> {
        self.local_child_snapshot(url, owner, access).ok().flatten()
    }

    fn local_child_snapshot(
        &self,
        url: &Url,
        owner: Option<DomHandle>,
        access: LocalUrlAccess<'_>,
    ) -> LocalSnapshot {
        Ok(match url.scheme() {
            "about" if url.path() == "blank" => Some(ChildBrowsingContextSnapshot::html(
                url.clone(),
                "<!DOCTYPE html><html><head></head><body></body></html>".into(),
            )),
            "blob" | "data" => {
                let Some(Ok(response)) = access.resolve(url, "GET") else {
                    return Ok(None);
                };
                let (mut head, bytes) = response.into_byte_parts();
                match NavigationOutcome::for_child(&mut head) {
                    NavigationOutcome::Commit(_) => {}
                    NavigationOutcome::Download(_) => {
                        return Err(LocalChildNavigationAbort::Download(Box::new(
                            crate::runtime::RendererPendingDownloadResponse {
                                final_url: head.final_url.into(),
                                status: head.status,
                                headers: head.headers,
                                body: bytes.into(),
                            },
                        )));
                    }
                    _ => return Err(LocalChildNavigationAbort::Ignore),
                }
                let policy_container = DocumentPolicyContainer::from_navigation_response_headers(
                    &head.headers,
                    &head.final_url,
                );
                let encoding_context = owner
                    .map(|handle| self.child_document_encoding_context(handle))
                    .unwrap_or_default();
                let (document, content_type) = decode_child_document(
                    &bytes,
                    &head,
                    &head.final_url,
                    &encoding_context,
                    &policy_container,
                );
                Some(
                    ChildBrowsingContextSnapshot::new(head.final_url, document, content_type)
                        .with_policy_container(policy_container),
                )
            }
            _ => None,
        })
    }

    pub(in crate::native_bridge::context_host) fn materialize_local_child_snapshot_for_bootstrap(
        &self,
        handle: DomHandle,
        bootstrap: &ChildBrowsingContextBootstrap,
    ) -> LocalSnapshot {
        let snapshot = match bootstrap {
            ChildBrowsingContextBootstrap::AboutBlank => ChildBrowsingContextSnapshot::about_blank(
                self.document_base_url_for_child_context(handle),
            ),
            ChildBrowsingContextBootstrap::Srcdoc { base_url, markup } => {
                ChildBrowsingContextSnapshot::srcdoc(base_url.clone(), markup.clone())
            }
            ChildBrowsingContextBootstrap::Url(url) => {
                return self.local_child_navigation(handle, url);
            }
            ChildBrowsingContextBootstrap::Request(_) => return Ok(None),
        };
        let policy = self.inherited_child_policy_container(handle);
        Ok(Some(self.apply_page_csp_bypass_to_child_snapshot(
            snapshot.with_policy_container(policy),
        )))
    }
}

fn child_document_content_type_for_url(url: &Url) -> Option<String> {
    resource_mime_essence_for_url(url.as_str(), url.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_decode_uses_the_mime_record_selected_for_navigation() {
        let data = Url::parse("data:,example").unwrap();
        let mut head = LocalUrlAccess::Resource(None)
            .resolve(&data, "GET")
            .unwrap()
            .unwrap()
            .head();
        head.final_url = Url::parse("https://example.test/frame").unwrap();
        head.headers = vec![
            ("content-type".to_owned(), b"text/plain".to_vec()),
            (
                "Content-Type".to_owned(),
                b" Image/SVG+XML ; charset=windows-1252 ".to_vec(),
            ),
        ];
        assert!(matches!(
            NavigationOutcome::for_child(&mut head),
            NavigationOutcome::Commit(_)
        ));
        head.headers = vec![(
            "Content-Type".to_owned(),
            b"application/octet-stream".to_vec(),
        )];
        let (document, mime) = decode_child_document(
            b"<svg>caf\xe9</svg>",
            &head,
            &head.final_url,
            &ChildDocumentEncodingContext::default(),
            &DocumentPolicyContainer::default(),
        );
        assert_eq!(mime.as_deref(), Some("image/svg+xml"));
        assert_eq!(document.parser_input(), "<svg>café</svg>");
        assert_eq!(document.encoding, "windows-1252");

        head.network_metadata = Default::default();
        head.headers = vec![("Content-Type".to_owned(), b" ".to_vec())];
        assert!(head.select_document_mime().is_none());
        head.headers = vec![("Content-Type".to_owned(), b"image/svg+xml".to_vec())];
        let (_, mime) = decode_child_document(
            b"<p>plain</p>",
            &head,
            &head.final_url,
            &ChildDocumentEncodingContext::default(),
            &DocumentPolicyContainer::default(),
        );
        assert_eq!(mime, None);
    }

    #[test]
    fn child_document_content_type_routes_through_web_mime_helpers() {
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
