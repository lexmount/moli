use super::super::ChildBrowsingContextNavigationRequest;
use super::*;
use crate::dom::native::Node;
use crate::native_bridge::{OwnerDispatchScope, element::parse_url_with_document_query_encoding};
use std::sync::atomic::{AtomicU64, Ordering};

// Frame ids are exposed to CDP and BiDi, where they address frames across
// Pages and user contexts. Do not reuse them when a document is replaced.
static NEXT_CHILD_BROWSING_CONTEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ChildFrameOwnerElementKind {
    #[default]
    Iframe,
    Frame,
    Embed,
    Object,
}

impl ChildFrameOwnerElementKind {
    pub(super) fn navigation_destination(self) -> moli_fetch::NavigationRequestDestination {
        match self {
            Self::Iframe => moli_fetch::NavigationRequestDestination::Iframe,
            Self::Frame => moli_fetch::NavigationRequestDestination::Frame,
            Self::Embed => moli_fetch::NavigationRequestDestination::Embed,
            Self::Object => moli_fetch::NavigationRequestDestination::Object,
        }
    }

    pub(super) fn navigation_attribute(self) -> &'static str {
        match self {
            Self::Iframe | Self::Frame | Self::Embed => "src",
            Self::Object => "data",
        }
    }

    fn always_hosts_document(self) -> bool {
        matches!(self, Self::Iframe | Self::Frame)
    }
}

impl PageScriptHost {
    pub(crate) fn clear_child_frame_navigation_attribute_state(&mut self, handle: DomHandle) {
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            entry.ignored_attribute_bootstrap = None;
            entry.same_document_attribute_bootstrap = None;
        }
    }

    pub(crate) fn child_frame_src_attribute_navigation_is_handled(
        &self,
        handle: DomHandle,
    ) -> bool {
        self.dom_host().get_attribute(handle, "srcdoc").is_some()
            || self
                .child_browsing_contexts
                .get(&handle)
                .is_some_and(|entry| {
                    entry.ignored_attribute_bootstrap.is_some()
                        || entry.same_document_attribute_bootstrap.is_some()
                        || entry.loading == ChildFrameLoading::Deferred
                })
    }

    pub(crate) fn run_child_frame_attribute_fragment_navigation(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) -> bool {
        let Some(url) = self
            .child_browsing_contexts
            .get(&handle)
            .and_then(|entry| entry.same_document_attribute_bootstrap.as_ref())
            .and_then(Self::child_browsing_context_bootstrap_url)
        else {
            return false;
        };
        let kind = if self.child_frame_attribute_navigation_replaces_current_entry(handle, &url) {
            crate::context_bootstrap::LocationNavigationKind::Replace
        } else {
            crate::context_bootstrap::LocationNavigationKind::Assign
        };
        let source_can_access_target =
            self.owner_dispatch_scope_for_node(handle)
                .is_some_and(|source| {
                    self.window_scopes_have_same_origin_domain(
                        source,
                        OwnerDispatchScope::Child(handle),
                    )
                });
        let Ok(context) = self.ensure_prebootstrapped_child_default_context(scope, handle) else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        let window = context.global(scope);
        let Some(location) = crate::context_bootstrap::window_location_for_holder(scope, window)
        else {
            return false;
        };
        // Every native attribute mutation uses this path, including Attr.value.
        // The prior document load stays independent of this fragment update.
        crate::context_bootstrap::navigate_location_object_for_element_fragment(
            scope,
            location,
            url.as_str(),
            kind,
            None,
            false,
            source_can_access_target,
        );
        true
    }

    pub(super) fn child_frame_attribute_bootstrap_repeats_ancestor(
        &self,
        handle: DomHandle,
        bootstrap: &ChildBrowsingContextBootstrap,
    ) -> bool {
        if !matches!(
            self.child_frame_owner_element_kind(handle),
            Some(ChildFrameOwnerElementKind::Iframe | ChildFrameOwnerElementKind::Frame)
        ) || matches!(bootstrap, ChildBrowsingContextBootstrap::Srcdoc { .. })
        {
            return false;
        }
        let Some(url) = Self::child_browsing_context_bootstrap_url(bootstrap) else {
            return false;
        };
        // The shared iframe/frame attribute steps reject even one matching
        // ancestor. This is separate from the general navigation recursion cap.
        let mut child = handle;
        for _ in 0..=self.child_browsing_contexts.len() {
            if self.document_url_for_child_context(child)[..url::Position::AfterQuery]
                == url[..url::Position::AfterQuery]
            {
                return true;
            }
            let Some(parent) = self.child_browsing_context_parent_handle(child) else {
                break;
            };
            child = parent;
        }
        false
    }

    pub(in crate::native_bridge::context_host) fn child_browsing_context_initial_live_bootstrap(
        attribute_bootstrap: &ChildBrowsingContextBootstrap,
    ) -> ChildBrowsingContextBootstrap {
        match attribute_bootstrap {
            ChildBrowsingContextBootstrap::Url(url) if moli_url::is_about_blank(url) => {
                attribute_bootstrap.clone()
            }
            ChildBrowsingContextBootstrap::Url(_)
            | ChildBrowsingContextBootstrap::Request(_)
            | ChildBrowsingContextBootstrap::Srcdoc { .. } => {
                ChildBrowsingContextBootstrap::AboutBlank
            }
            ChildBrowsingContextBootstrap::AboutBlank => attribute_bootstrap.clone(),
        }
    }

    pub(in crate::native_bridge::context_host) fn is_child_browsing_context_host_handle(
        &self,
        handle: DomHandle,
    ) -> bool {
        self.child_frame_owner_element_kind(handle).is_some()
    }

    pub(super) fn embedded_document_owner_is_undisplayed(&self, handle: DomHandle) -> bool {
        self.child_frame_owner_element_kind(handle)
            .is_some_and(|kind| !kind.always_hosts_document())
            && !crate::native_bridge::element::can_load_embedded_document(self, handle)
    }

    pub(in crate::native_bridge::context_host) fn child_browsing_context_host_is_object_element(
        &self,
        handle: DomHandle,
    ) -> bool {
        self.child_frame_owner_element_kind(handle) == Some(ChildFrameOwnerElementKind::Object)
    }

    pub(super) fn child_frame_owner_element_kind(
        &self,
        handle: DomHandle,
    ) -> Option<ChildFrameOwnerElementKind> {
        let element = self.dom_host().node(handle)?.as_element()?;
        let kind = match element.local_name() {
            "iframe" => ChildFrameOwnerElementKind::Iframe,
            "frame" => ChildFrameOwnerElementKind::Frame,
            "embed" => ChildFrameOwnerElementKind::Embed,
            "object" => ChildFrameOwnerElementKind::Object,
            _ => return None,
        };
        (element.namespace() == "http://www.w3.org/1999/xhtml").then_some(kind)
    }

    pub(crate) fn frame_owner_attribute_requires_child_refresh(
        &self,
        handle: DomHandle,
        attribute_name: &str,
    ) -> bool {
        let Some(kind) = self.child_frame_owner_element_kind(handle) else {
            return false;
        };
        let common_identity = attribute_name.eq_ignore_ascii_case("name")
            || attribute_name.eq_ignore_ascii_case("id");
        match kind {
            ChildFrameOwnerElementKind::Iframe | ChildFrameOwnerElementKind::Frame => {
                self.child_browsing_contexts.contains_key(&handle)
                    && (common_identity
                        || (matches!(kind, ChildFrameOwnerElementKind::Iframe)
                            && attribute_name.eq_ignore_ascii_case("loading"))
                        || ["src", "srcdoc", "credentialless"]
                            .into_iter()
                            .any(|name| attribute_name.eq_ignore_ascii_case(name)))
            }
            ChildFrameOwnerElementKind::Embed | ChildFrameOwnerElementKind::Object => {
                common_identity
                    || attribute_name.eq_ignore_ascii_case(kind.navigation_attribute())
                    || attribute_name.eq_ignore_ascii_case("type")
            }
        }
    }

    pub(crate) fn frame_owner_navigation_attribute_matches(
        &self,
        handle: DomHandle,
        attribute_name: &str,
    ) -> bool {
        self.child_frame_owner_element_kind(handle)
            .is_some_and(|kind| attribute_name.eq_ignore_ascii_case(kind.navigation_attribute()))
    }

    pub(crate) fn clear_object_fallback_for_attribute_change(
        &mut self,
        handle: DomHandle,
        attribute_name: &str,
    ) {
        if matches!(
            self.child_frame_owner_element_kind(handle),
            Some(ChildFrameOwnerElementKind::Object | ChildFrameOwnerElementKind::Embed)
        ) && ["data", "src", "type"]
            .into_iter()
            .any(|name| attribute_name.eq_ignore_ascii_case(name))
        {
            self.cancel_embedded_image_resource(handle);
            self.embedded_content_csp_admissions.remove(&handle);
        }
        if self.child_browsing_context_host_is_object_element(handle)
            && ["data", "type"]
                .into_iter()
                .any(|name| attribute_name.eq_ignore_ascii_case(name))
        {
            self.cancel_object_resource_selection(handle);
            self.object_fallback_bootstraps.remove(&handle);
        }
    }

    pub(super) fn child_frame_loading_disabled_for_document(&self, handle: DomHandle) -> bool {
        self.dom_host()
            .owner_document_handle(handle)
            .is_some_and(|document| {
                self.subframe_loading_disabled_documents
                    .borrow()
                    .contains_key(&document)
            })
    }

    pub(crate) fn child_browsing_context_host_is_active(&self, handle: DomHandle) -> bool {
        if self
            .dom_host()
            .owner_document_handle(handle)
            .is_none_or(|document| !self.document_has_browsing_context(document))
            || self.child_frame_loading_disabled_for_document(handle)
        {
            return false;
        }
        self.dom_host().is_connected_to_document(handle)
    }

    pub(in crate::native_bridge::context_host) fn document_base_url_for_child_context(
        &self,
        handle: DomHandle,
    ) -> Url {
        let document = if self.dom_host().node(handle).is_some_and(Node::is_document) {
            Some(handle)
        } else {
            self.dom_host().node(handle).and_then(Node::owner_document)
        };
        document
            .map(|document| self.document_base_url_for_handle(document))
            .or_else(|| self.dom_host().document_base_url())
            .unwrap_or_else(|| self.document_url().clone())
    }

    pub(crate) fn document_url_for_child_context(&self, handle: DomHandle) -> Url {
        let document = if self.dom_host().node(handle).is_some_and(Node::is_document) {
            Some(handle)
        } else {
            self.dom_host().node(handle).and_then(Node::owner_document)
        };
        document
            .map(|document| self.document_url_for_handle(document))
            .or_else(|| self.dom_host().document_url().cloned())
            .unwrap_or_else(|| self.document_url().clone())
    }

    pub(in crate::native_bridge::context_host) fn resolve_child_browsing_context_url(
        &self,
        handle: DomHandle,
        raw: &str,
    ) -> Url {
        let base = self.document_base_url_for_child_context(handle);
        Url::options()
            .base_url(Some(&base))
            .parse(raw)
            .unwrap_or_else(|_| Url::parse("about:blank").expect("static about:blank should parse"))
    }

    pub(in crate::native_bridge::context_host) fn parse_child_frame_owner_attribute_url(
        &self,
        handle: DomHandle,
        raw: &str,
    ) -> Option<Url> {
        let base = self.document_base_url_for_child_context(handle);
        parse_url_with_document_query_encoding(self, handle, &base, raw).ok()
    }

    pub(in crate::native_bridge::context_host) fn child_frame_owner_file_url_is_unavailable(
        &self,
        handle: DomHandle,
        url: &Url,
    ) -> bool {
        url.scheme() == "file"
            && !self
                .owner_dispatch_scope_for_node(handle)
                .and_then(|scope| self.document_resource_loader_for_dispatch_scope(scope))
                .is_some_and(|owner| owner.request_client().has_document_file_access())
    }

    pub(super) fn child_frame_loading_disabled_by_loader(&self, handle: DomHandle) -> bool {
        let owner = self
            .owner_dispatch_scope_for_node(handle)
            .unwrap_or(crate::native_bridge::OwnerDispatchScope::Top);
        self.document_resource_loader_for_dispatch_scope(owner)
            .is_some_and(|loader| !loader.request_client().subframe_loading_enabled())
    }

    pub(in crate::native_bridge::context_host) fn child_browsing_context_bootstrap_for_handle(
        &self,
        handle: DomHandle,
    ) -> Option<ChildBrowsingContextBootstrap> {
        let kind = self.child_frame_owner_element_kind(handle)?;
        if !self.child_browsing_context_host_is_active(handle) {
            return None;
        }
        if self.embedded_content_request_is_csp_blocked(handle) {
            return None;
        }
        if self.child_frame_loading_disabled_by_loader(handle) {
            return None;
        }

        if matches!(
            kind,
            ChildFrameOwnerElementKind::Iframe | ChildFrameOwnerElementKind::Frame
        ) && let Some(srcdoc) = self.dom_host().get_attribute(handle, "srcdoc")
        {
            return Some(ChildBrowsingContextBootstrap::Srcdoc {
                base_url: self.document_base_url_for_child_context(handle),
                markup: srcdoc,
            });
        }

        let raw_url = self
            .dom_host()
            .get_attribute(handle, kind.navigation_attribute())
            .unwrap_or_default();
        let raw_url = raw_url.trim();
        if raw_url.is_empty() {
            return kind
                .always_hosts_document()
                .then_some(ChildBrowsingContextBootstrap::AboutBlank);
        }

        let Some(url) = self.parse_child_frame_owner_attribute_url(handle, raw_url) else {
            return kind.always_hosts_document().then(|| {
                ChildBrowsingContextBootstrap::Url(
                    Url::parse("about:blank").expect("static about:blank should parse"),
                )
            });
        };
        if self.child_frame_owner_file_url_is_unavailable(handle, &url) {
            return kind
                .always_hosts_document()
                .then_some(ChildBrowsingContextBootstrap::AboutBlank);
        }
        if !kind.always_hosts_document()
            && (url.scheme() == "javascript"
                || self.embedded_content_is_suppressed(handle)
                || !self.embedded_content_selects_nested_document(handle, raw_url, &url))
        {
            return None;
        }
        let bootstrap = if !kind.always_hosts_document()
            && !moli_url::is_about_blank(&url)
            && !matches!(url.scheme(), "http" | "https" | "blob" | "data")
        {
            // embed/object setup fetches its attribute resource. Preserve that
            // distinction from iframe/frame navigation so Fetch rejects the
            // unsupported schemes instead of leaving a local bootstrap pending.
            ChildBrowsingContextBootstrap::Request(ChildBrowsingContextNavigationRequest {
                initiator: self
                    .navigation_initiator_for_owner(self.owner_dispatch_scope_for_node(handle)?)?,
                url,
                method: "GET".to_owned(),
                body: None,
                request_headers: Vec::new(),
            })
        } else {
            ChildBrowsingContextBootstrap::Url(url)
        };
        if kind == ChildFrameOwnerElementKind::Object
            && self.object_fallback_bootstraps.get(&handle) == Some(&bootstrap)
        {
            return None;
        }
        Some(bootstrap)
    }

    pub(in crate::native_bridge::context_host) fn embedded_content_is_suppressed(
        &self,
        handle: DomHandle,
    ) -> bool {
        let mut current = self.dom_host().parent_node(handle);
        while let Some(ancestor) = current {
            if self.dom_host().is_html_element_named(ancestor, "audio")
                || self.dom_host().is_html_element_named(ancestor, "video")
                || self.dom_host().is_html_element_named(ancestor, "embed")
            {
                return true;
            }
            if self.dom_host().is_html_element_named(ancestor, "object")
                && (self.child_browsing_contexts.contains_key(&ancestor)
                    || self.image_resource_is_ready(ancestor))
            {
                return true;
            }
            current = self.dom_host().parent_node(ancestor);
        }
        false
    }

    fn embedded_content_selects_nested_document(
        &self,
        handle: DomHandle,
        raw_url: &str,
        url: &Url,
    ) -> bool {
        let mime = self.embedded_content_mime_hint(handle, raw_url, url);
        let Some(mime) = mime else {
            // Blink also defaults an unclassified plug-in element URL to a frame.
            return true;
        };
        if moli_web_mime::is_image_mime(&mime) && !moli_web_mime::is_xml_document_mime(&mime) {
            return false;
        }
        moli_web_mime::is_html_document_mime(&mime)
            || moli_web_mime::is_xml_document_mime(&mime)
            || moli_web_mime::is_text_mime(&mime)
            || moli_web_mime::is_json_mime(&mime)
            || moli_web_mime::is_javascript_mime(&mime)
            || crate::navigation_document::media_document_element(&mime).is_some()
    }

    pub(super) fn embedded_content_mime_hint(
        &self,
        handle: DomHandle,
        raw_url: &str,
        url: &Url,
    ) -> Option<String> {
        let declared_type = self
            .dom_host()
            .get_attribute(handle, "type")
            .filter(|value| !value.trim().is_empty());
        match declared_type {
            Some(value) => moli_web_mime::mime_essence(value.trim()),
            None => moli_web_mime::resource_mime_essence_for_url(raw_url, url.path()),
        }
    }

    pub(in crate::native_bridge::context_host) fn collect_child_browsing_context_host_handles(
        &self,
        root: DomHandle,
        out: &mut Vec<DomHandle>,
    ) {
        if self.dom_host().is_connected(root) {
            out.extend(
                self.dom_host()
                    .child_browsing_context_host_candidate_handles_in_subtree_in_document_order(
                        root,
                    ),
            );
            return;
        }
        if self.is_child_browsing_context_host_handle(root) {
            out.push(root);
        }
        // Disconnected hosts no longer use the connected-tree candidate index.
        // Their shadow trees still contain browsing contexts to unload and retire.
        if let Some(shadow_root) = self.dom_host().shadow_root_handle(root) {
            self.collect_child_browsing_context_host_handles(shadow_root, out);
        }
        for child in self.dom_host().child_handles(root) {
            self.collect_child_browsing_context_host_handles(child, out);
        }
    }

    pub(in crate::native_bridge::context_host) fn next_child_browsing_context_frame_id(
        &mut self,
    ) -> String {
        let next_id = NEXT_CHILD_BROWSING_CONTEXT_ID.fetch_add(1, Ordering::Relaxed);
        format!("child-browsing-context-{next_id}")
    }
}
