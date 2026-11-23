use std::borrow::Cow;

use super::{
    OwnerDispatchScope, PageScriptHost, child_documents::ChildDocumentNavigationInitiator,
};
use crate::network_host::controlled_resource::{ControlledXhrContext, XhrInterceptionRoute};
use crate::types::SubresourceResourceType;
use crate::{
    content_security_policy::{
        ContentSecurityPolicyDisposition, ContentSecurityPolicyNonUrlKind,
        ContentSecurityPolicyRedirectStatus, ContentSecurityPolicyResourceKind,
        ContentSecurityPolicyScriptElementRequest, IsolatedWorldTrustedTypesPolicy,
        TrustedTypesForScriptRequirements, current_script_violation_location,
    },
    context_bootstrap::CHILD_BROWSING_CONTEXT_HANDLE_SLOT,
    document_runtime::{
        DocumentContentSecurityPolicyCheck, DocumentContentSecurityPolicyViolation,
        DocumentCspViolationMetadata, DocumentPolicyContainer, DocumentSubresourceCspKind,
        DomHandle,
    },
    native_bridge::{
        active_child_window_handle, active_lightweight_popup_id,
        child_window_handle_from_marker_data, entered_child_window_handle,
    },
    util::{context_host_ptr_from_context_slot, get_private_value},
};
use url::Url;

#[derive(Debug)]
#[must_use = "the caller must stop a request when CSP blocks it"]
pub(crate) enum DocumentCspOutcome {
    Allowed,
    Blocked(DocumentContentSecurityPolicyViolation),
    SkippedNonTopContext,
}

/// Borrow the committed policy for synchronous checks. Only consumers that outlive
/// the check (navigation, workers and requests) need to freeze their own copy.
pub(crate) struct OwnerDocumentPolicy<'a> {
    pub(crate) owner: OwnerDispatchScope,
    pub(crate) document_handle: Option<DomHandle>,
    pub(crate) document_url: Cow<'a, url::Url>,
    pub(crate) policy_container: &'a DocumentPolicyContainer,
}

#[derive(Clone)]
struct OwnerDocumentPolicySnapshot {
    document_handle: Option<DomHandle>,
    document_url: url::Url,
    policy_container: DocumentPolicyContainer,
}

#[derive(Clone)]
pub(super) struct WindowGlobalCspContext {
    identity: super::WindowExecutionContextIdentity,
    retained_policy: OwnerDocumentPolicySnapshot,
}

const JAVASCRIPT_URL_TRUSTED_TYPES_SINK: &str = "Location href";

fn security_origin_from_serialized(origin: &str) -> url::Origin {
    url::Url::parse(origin).map_or_else(|_| url::Origin::new_opaque(), |url| url.origin())
}

fn policy_child_window_handle(scope: &mut v8::PinScope<'_, '_>) -> Option<DomHandle> {
    if let Some(handle) = active_child_window_handle(scope) {
        return Some(handle);
    }
    let global = scope.get_current_context().global(scope);
    get_private_value(scope, global, CHILD_BROWSING_CONTEXT_HANDLE_SLOT)
        .and_then(|value| child_window_handle_from_marker_data(scope, value))
}

fn policy_owner_dispatch_scope(scope: &mut v8::PinScope<'_, '_>) -> OwnerDispatchScope {
    if let Some(handle) = policy_child_window_handle(scope) {
        return OwnerDispatchScope::Child(handle);
    }
    if let Some(popup_id) = active_lightweight_popup_id(scope) {
        return OwnerDispatchScope::LightweightPopup(popup_id);
    }
    // A borrowed popup intrinsic enters its realm without an ambient popup
    // task marker. Its Document still owns code generation and Trusted Types.
    let global = scope.get_current_context().global(scope);
    policy_owner_dispatch_scope_for_global(scope, global)
}

fn policy_owner_dispatch_scope_for_global<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
) -> OwnerDispatchScope {
    if let Some(handle) = get_private_value(scope, global, CHILD_BROWSING_CONTEXT_HANDLE_SLOT)
        .and_then(|value| child_window_handle_from_marker_data(scope, value))
    {
        return OwnerDispatchScope::Child(handle);
    }
    if let Some(id) = crate::native_bridge::lightweight_popup_id_from_window(scope, global) {
        return OwnerDispatchScope::LightweightPopup(id);
    }
    OwnerDispatchScope::Top
}

impl DocumentCspOutcome {
    pub(crate) fn blocks_request(&self) -> bool {
        matches!(self, Self::Blocked(_))
    }

    pub(crate) fn into_blocking_violation(self) -> Option<DocumentContentSecurityPolicyViolation> {
        match self {
            Self::Blocked(violation) => Some(violation),
            Self::Allowed | Self::SkippedNonTopContext => None,
        }
    }
}

impl PageScriptHost {
    pub(crate) fn xhr_interception_route(
        &mut self,
        owner: crate::native_bridge::OwnerDispatchScope,
    ) -> Result<XhrInterceptionRoute, &'static str> {
        if !self.should_intercept_subresource(SubresourceResourceType::Xhr) {
            return Ok(XhrInterceptionRoute::Ordinary);
        }
        if self.renderer_output_journal().is_none() {
            return Ok(XhrInterceptionRoute::Compatibility);
        }
        let interception = self
            .native_interception_context()
            .ok_or("XHR interception Document is no longer active")?;
        let connect_policy = self
            .document_connect_policy_snapshot_for_owner(owner)
            .ok_or("XHR interception Document policy is unavailable")?;
        Ok(XhrInterceptionRoute::Native(ControlledXhrContext {
            csp_source_location: Default::default(),
            interception,
            connect_policy,
        }))
    }

    /// Retain CSP settings as native data, without keeping the V8 realm alive.
    /// Every Document in this global shares the record, including updates when
    /// an initial empty Window receives its committed Document.
    pub(crate) fn retain_window_global_csp_context(&self, context: v8::Local<'_, v8::Context>) {
        let Some(identity) = self
            .window_execution_context_identity_for_access_check(context)
            .filter(|identity| self.window_execution_context_identity_is_current(*identity))
        else {
            return;
        };
        let Some(retained_policy) = self.owner_document_policy_snapshot(identity.dispatch_scope())
        else {
            return;
        };
        let document = retained_policy.document_handle;
        let replacement = WindowGlobalCspContext {
            identity,
            retained_policy,
        };
        let record = match context.get_slot::<std::cell::RefCell<WindowGlobalCspContext>>() {
            Some(record) if record.borrow().identity == identity => {
                *record.borrow_mut() = replacement;
                record
            }
            _ => {
                let record = std::rc::Rc::new(std::cell::RefCell::new(replacement));
                context.set_slot(record.clone());
                record
            }
        };
        if let Some(document) = document {
            self.document_global_csp_contexts
                .borrow_mut()
                .insert(document, record);
        }
    }

    /// Inline checks use the Document's relevant global, independently of the
    /// calling realm, a synthetic defaultView, or a future adopter.
    pub(crate) fn register_windowless_document_csp_context(
        &mut self,
        document: DomHandle,
        context: v8::Local<'_, v8::Context>,
    ) {
        self.retain_window_global_csp_context(context);
        if let Some(record) = context.get_slot::<std::cell::RefCell<WindowGlobalCspContext>>() {
            self.document_global_csp_contexts
                .borrow_mut()
                .insert(document, record);
        }
    }

    pub(crate) fn windowless_inline_event_handler_csp_admission(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        element: DomHandle,
        source: &str,
    ) -> Option<bool> {
        let document = self.dom_host().owner_document_handle(element)?;
        let mut context = self
            .document_global_csp_contexts
            .borrow()
            .get(&document)
            .cloned();
        if context.is_none()
            && let Some(creator) = self
                .dom_host()
                .dom()
                .inert_template_document_creator(document)
        {
            context = self
                .document_global_csp_contexts
                .borrow()
                .get(&creator)
                .cloned();
            if context.is_none()
                && let Some(owner) = self.owner_dispatch_scope_for_node(creator)
                && let Some(identity) = self
                    .current_runtime_window_execution_context_identity_for_dispatch_scope(
                        scope, owner,
                    )
                && let Some(retained_policy) = self.owner_document_policy_snapshot(owner)
            {
                let record = std::rc::Rc::new(std::cell::RefCell::new(WindowGlobalCspContext {
                    identity,
                    retained_policy,
                }));
                self.document_global_csp_contexts
                    .borrow_mut()
                    .insert(creator, record.clone());
                context = Some(record);
            }
            if let Some(context) = &context {
                self.document_global_csp_contexts
                    .borrow_mut()
                    .insert(document, context.clone());
            }
        }
        let context = context?.borrow().clone();
        let mut snapshot = if self.window_execution_context_identity_is_current(context.identity) {
            self.owner_document_policy_snapshot(context.identity.dispatch_scope())?
        } else {
            // Retained realms keep their outgoing settings and native meta
            // policy delivery. Reusing an iframe cannot lend a new Window's CSP.
            context.retained_policy
        };
        if !self.window_execution_context_identity_is_current(context.identity)
            && let Some(url) = snapshot
                .document_handle
                .and_then(|document| self.dom_host().document_url_for_handle(document))
        {
            snapshot.document_url = url.clone();
        }
        let check = unsafe { &*self.document_runtime }.inline_source_csp_check_for_document(
            snapshot.document_handle,
            &snapshot.document_url,
            &snapshot.policy_container.response_content_security_policies,
            &snapshot
                .policy_container
                .response_content_security_report_only_policies,
            &snapshot
                .policy_container
                .content_security_reporting_endpoints,
            ContentSecurityPolicyNonUrlKind::DocumentInlineEventHandler,
            source,
        );
        let reporting_context = self
            .window_execution_context_identity_for_access_check(scope.get_current_context())
            .filter(|identity| self.window_execution_context_identity_is_current(*identity));
        Some(match reporting_context {
            Some(identity) => self.report_inline_csp_check(
                scope,
                identity.dispatch_scope(),
                Some(element),
                check,
                None,
            ),
            // An inactive global cannot dispatch a reporting task through a
            // replacement Window, but enforce and report-only remain distinct.
            None => check.into_violations().1.into_iter().next().is_none(),
        })
    }

    pub(crate) fn allows_script_focus(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        target_document: DomHandle,
    ) -> bool {
        let Some(context) = scope.get_incumbent_context() else {
            return false;
        };
        let Some(source_ptr) = context_host_ptr_from_context_slot(context) else {
            return false;
        };
        // The incumbent Window can belong to a different PageScriptHost from
        // the receiver. A live realm supplies its own activation and policy.
        let source = unsafe { &*source_ptr };
        let Some(identity) = source.window_execution_context_identity_for_access_check(context)
        else {
            return false;
        };
        if !source.window_execution_context_identity_is_current(identity)
            || !self.document_is_fully_active(target_document)
        {
            return false;
        }
        let owner = identity.dispatch_scope();
        let Some(snapshot) = source.owner_document_policy(owner) else {
            return false;
        };
        let Some(source_document) = snapshot
            .document_handle
            .filter(|document| source.document_is_fully_active(*document))
        else {
            return false;
        };
        let policy = snapshot.policy_container;
        let policy_allows_focus = if policy.sandbox.restricts_navigation {
            policy
                .permissions_policy
                .focus_without_user_activation_enabled()
        } else {
            policy
                .permissions_policy
                .script_focus_without_user_activation_enabled()
        };
        // A frame can move focus within its traversable while it or one of
        // its descendants already has focus.
        policy_allows_focus
            || source.window_has_transient_user_activation(owner)
            || (std::ptr::eq(self, source)
                && self
                    .top_level_document_for_document(target_document)
                    .is_some_and(|root| {
                        self.top_level_document_for_document(source_document) == Some(root)
                    })
                && self.document_has_focus(source_document))
    }

    pub(crate) fn document_allows_autofocus(&self, document: DomHandle) -> bool {
        let Some(endpoint) = self.window_endpoint_for_document(document) else {
            return false;
        };
        let dispatch_scope = endpoint.dispatch_scope();
        let allows = |policy: &DocumentPolicyContainer| {
            policy.sandbox.allows_scripts
                && (policy
                    .permissions_policy
                    .focus_without_user_activation_enabled()
                    || self.window_has_transient_user_activation(dispatch_scope))
        };
        match dispatch_scope {
            OwnerDispatchScope::Top => allows(self.document_policy_container()),
            OwnerDispatchScope::LightweightPopup(popup_id) => self
                .lightweight_popup_policy_container(popup_id)
                .is_some_and(allows),
            OwnerDispatchScope::Child(handle) => self
                .child_browsing_contexts
                .get(&handle)
                .is_some_and(|entry| allows(entry.document_policy_container())),
        }
    }

    pub(in crate::native_bridge::context_host) fn preload_link_csp_check(
        &self,
        link: DomHandle,
        request_url: &url::Url,
    ) -> Option<DocumentContentSecurityPolicyCheck> {
        let owner = self.owner_dispatch_scope_for_node(link)?;
        let snapshot = self.owner_document_policy(owner)?;
        Some(
            unsafe { &*self.document_runtime }.preload_link_csp_check_for_document(
                snapshot.document_handle,
                &snapshot.document_url,
                snapshot.policy_container,
                link,
                request_url,
            ),
        )
    }

    pub(crate) fn base_url_content_security_policy_check(
        &self,
        check: &crate::dom::native::DocumentBaseUrlPolicyCheck,
    ) -> Option<(
        crate::frame_owner_model::FrameDocumentTaskOwner,
        DocumentContentSecurityPolicyCheck,
    )> {
        if unsafe { &*self.document_runtime }.bypass_content_security_policy() {
            return None;
        }
        let dispatch_scope = self.owner_dispatch_scope_for_node(check.document)?;
        let owner = match dispatch_scope {
            OwnerDispatchScope::Top => self.current_main_document_task_owner()?,
            OwnerDispatchScope::Child(handle) => self.current_child_document_task_owner(handle)?,
            OwnerDispatchScope::LightweightPopup(_) => return None,
        };
        let snapshot = self.owner_document_policy(dispatch_scope)?;
        let result = unsafe { &*self.document_runtime }
            .base_url_content_security_policy_check_for_document(
                check.document,
                &snapshot.document_url,
                snapshot.policy_container,
                &check.url,
            );
        Some((owner, result))
    }

    fn owner_document_policy_snapshot(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<OwnerDocumentPolicySnapshot> {
        let policy = self.owner_document_policy(owner)?;
        Some(OwnerDocumentPolicySnapshot {
            document_handle: policy.document_handle,
            document_url: policy.document_url.into_owned(),
            policy_container: policy.policy_container.clone(),
        })
    }

    fn owner_document_policy(&self, owner: OwnerDispatchScope) -> Option<OwnerDocumentPolicy<'_>> {
        // The committed container already includes inherited policy. Keep
        // its source address with the snapshot for subsequent notifications.
        let (document_handle, document_url) = match owner {
            OwnerDispatchScope::Top => (
                Some(self.document_handle()),
                Cow::Borrowed(self.document_url()),
            ),
            OwnerDispatchScope::Child(handle) => (
                self.child_browsing_context_document_handle(handle),
                Cow::Owned(self.child_browsing_context_current_url(handle)?),
            ),
            OwnerDispatchScope::LightweightPopup(id) => (
                self.lightweight_popup_document_handle(id),
                Cow::Owned(self.lightweight_popup_document_url(id)?),
            ),
        };
        Some(OwnerDocumentPolicy {
            owner,
            document_handle,
            document_url,
            policy_container: self.policy_container_for_owner(owner)?,
        })
    }

    pub(crate) fn policy_for_node(&self, node: DomHandle) -> Option<OwnerDocumentPolicy<'_>> {
        self.owner_document_policy(self.csp_owner_for_node(node)?)
    }

    pub(crate) fn policy_container_for_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<&DocumentPolicyContainer> {
        match owner {
            OwnerDispatchScope::Top => Some(self.document_policy_container()),
            OwnerDispatchScope::Child(handle) => self
                .child_browsing_contexts
                .get(&handle)
                .map(|entry| entry.document_policy_container()),
            OwnerDispatchScope::LightweightPopup(id) => self.lightweight_popup_policy_container(id),
        }
    }

    pub(crate) fn document_policy_container(
        &self,
    ) -> &crate::document_runtime::DocumentPolicyContainer {
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        unsafe { &*self.document_runtime }.document_policy_container()
    }

    fn capture_meta_policies(
        &self,
        policy: &OwnerDocumentPolicy<'_>,
    ) -> Vec<crate::content_security_policy::ContentSecurityPolicy> {
        let Some(document) = policy.document_handle else {
            return Vec::new();
        };
        let meta = unsafe { &*self.document_runtime }
            .meta_content_security_policies_for_document(document);
        if meta.is_empty() {
            return meta;
        }
        let origin = self
            .window_document_origin(policy.owner)
            .and_then(|origin| url::Url::parse(&origin).ok());
        meta.into_iter()
            .map(|policy_text| {
                policy_text.with_self_origin(origin.as_ref().unwrap_or(&policy.document_url))
            })
            .collect()
    }

    pub(crate) fn enforced_policies_for_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<Vec<crate::content_security_policy::ContentSecurityPolicy>> {
        let document = self.owner_document_policy(owner)?;
        let mut enforce = document
            .policy_container
            .response_content_security_policies
            .clone();
        enforce.extend(self.capture_meta_policies(&document));
        Some(enforce)
    }

    pub(crate) fn document_policy_container_for_inheritance(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<DocumentPolicyContainer> {
        let snapshot = self.owner_document_policy(owner)?;
        let mut policy = snapshot.policy_container.clone();
        policy
            .content_security_policy_self_url
            .get_or_insert_with(|| snapshot.document_url.as_ref().clone());
        if let Some(document) = snapshot.document_handle {
            // Meta policies are delivered separately from response headers.
            // Capture their current values so later creator mutations cannot
            // change the new Document's policy container.
            policy.referrer_policy =
                crate::context_bootstrap::document_referrer_policy_for_native_document(
                    self, document,
                );
            policy.inherited_meta_content_security_policies = self.capture_meta_policies(&snapshot);
        }
        Some(policy)
    }

    pub(crate) fn navigation_initiator_for_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<crate::runtime::RendererNavigationInitiator> {
        let policy = self.document_policy_container_for_inheritance(owner)?;
        let loader = self.document_resource_loader_for_dispatch_scope(owner)?;
        Some(crate::runtime::RendererNavigationInitiator::new(
            self.document_referrer_source_url_for_dispatch_scope(owner)?,
            loader.fetch_context().request_origin(),
            policy.referrer_policy.clone(),
            policy,
            loader.request_client().has_document_file_access(),
        ))
    }

    pub(crate) fn capture_about_document_state(
        &self,
        owner: OwnerDispatchScope,
        destination: &Url,
        source_element: Option<DomHandle>,
    ) -> Option<crate::runtime::RendererAboutDocumentState> {
        if !moli_url::is_about_blank(destination) {
            return None;
        }
        let owner = source_element
            .and_then(|element| self.owner_dispatch_scope_for_node(element))
            .unwrap_or(owner);
        let snapshot = self.owner_document_policy(owner)?;
        let origin = self.window_access_origin_for_dispatch_scope(owner)?;
        let mut policy_container = self.document_policy_container_for_inheritance(owner)?;
        let element_referrer_policy = source_element
            .and_then(|handle| self.dom_host().node(handle))
            .and_then(|node| node.as_element())
            .and_then(|element| {
                if element.attribute("rel").is_some_and(|rel| {
                    rel.split_ascii_whitespace()
                        .any(|token| token.eq_ignore_ascii_case("noreferrer"))
                }) {
                    Some("no-referrer".to_owned())
                } else {
                    element
                        .attribute("referrerpolicy")
                        .and_then(crate::referrer_policy::normalize_referrer_policy)
                }
            });
        policy_container.document_referrer = if origin.serialized_origin() == "null" {
            String::new()
        } else {
            moli_fetch::referrer_value(
                &snapshot.document_url,
                destination,
                element_referrer_policy.as_deref(),
                policy_container.referrer_policy.as_deref(),
            )
            .unwrap_or_default()
        };
        let base_url = snapshot
            .document_handle
            .map(|document| self.document_base_url_for_handle(document))
            .unwrap_or_else(|| snapshot.document_url.into_owned());
        Some(crate::runtime::RendererAboutDocumentState::new(
            origin,
            base_url,
            policy_container,
        ))
    }

    pub(crate) fn current_about_document_state(
        &self,
    ) -> Option<crate::runtime::RendererAboutDocumentState> {
        let state = self.about_document_state.as_ref()?;
        let mut policy = self.document_policy_container_for_inheritance(OwnerDispatchScope::Top)?;
        // Reload/traversal retains the navigation's original policy, unlike
        // a newly created Document inheriting the creator's current meta value.
        policy.referrer_policy = self.response_referrer_policy().map(ToOwned::to_owned);
        Some(crate::runtime::RendererAboutDocumentState::new(
            self.window_access_origin_for_dispatch_scope(OwnerDispatchScope::Top)?,
            state.base_url().clone(),
            policy,
        ))
    }

    pub(crate) fn set_main_about_document_state(
        &mut self,
        state: Option<crate::runtime::RendererAboutDocumentState>,
    ) {
        let state = state.filter(|_| moli_url::is_about_blank(self.document_url()));
        let document = self.document_handle();
        self.dom_host_mut()
            .set_document_fallback_base_url_for_handle(
                document,
                state.as_ref().map(|state| state.base_url().clone()),
            );
        if let Some(super::WindowAccessOrigin::Tuple {
            document_domain: Some(domain),
            ..
        }) = state.as_ref().map(|state| state.origin())
        {
            self.document_domain_override.set(domain.clone());
        }
        self.about_document_state = state;
    }

    pub(crate) fn document_response_preload_referrer_policy(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<String> {
        self.owner_document_policy(owner)?
            .policy_container
            .referrer_policy
            .clone()
    }

    pub(crate) fn document_connect_policy_snapshot_for_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<crate::document_runtime::DocumentConnectPolicySnapshot> {
        let snapshot = self.owner_document_policy(owner)?;
        // SAFETY: PageScriptHost belongs to the ScriptVm that owns this runtime.
        Some(
            unsafe { &*self.document_runtime }.document_connect_policy_snapshot_for_document(
                snapshot.document_handle,
                snapshot.policy_container,
            ),
        )
    }

    pub(crate) fn stylesheet_fetch_csp_context_for_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<crate::content_security_policy::StylesheetFetchCspContext> {
        let snapshot = self.owner_document_policy(owner)?;
        // about:blank/srcdoc (and blob Documents) can have a tuple origin
        // despite their URL. A live <base> must never redefine CSP's 'self'.
        let origin_url = (!matches!(snapshot.document_url.scheme(), "http" | "https" | "file"))
            .then_some(snapshot.document_handle)
            .flatten()
            .and_then(|document| {
                url::Url::parse(
                    &self
                        .document_security_origin(document)
                        .ascii_serialization(),
                )
                .ok()
            });
        Some(
            unsafe { &*self.document_runtime }.stylesheet_fetch_csp_context_for_document(
                snapshot.document_handle,
                &snapshot.document_url,
                snapshot.policy_container,
                origin_url,
            ),
        )
    }

    pub(crate) fn module_fetch_csp_context_for_owner(
        &self,
        owner: OwnerDispatchScope,
        request_url: &url::Url,
        kind: crate::module_runtime::ModuleKind,
        metadata: &crate::module_runtime::ModuleFetchMetadata,
    ) -> Option<crate::content_security_policy::ModuleFetchCspContext> {
        let snapshot = self.owner_document_policy(owner)?;
        Some(
            unsafe { &*self.document_runtime }.module_fetch_csp_context_for_document(
                snapshot.document_handle,
                &snapshot.document_url,
                snapshot.policy_container,
                kind,
                metadata,
                request_url,
                Some(owner),
            ),
        )
    }

    pub(crate) fn local_worker_content_security_policy_source_for_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<crate::content_security_policy::ContentSecurityPolicySource> {
        let snapshot = self.owner_document_policy(owner)?;
        // SAFETY: this host and its DocumentRuntime belong to the same ScriptVm.
        Some(
            unsafe { &*self.document_runtime }.local_worker_content_security_policy_source(
                snapshot.document_handle,
                &snapshot.document_url,
                snapshot.policy_container,
            ),
        )
    }

    pub(crate) fn local_worker_content_security_policy_source_for_global<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        global: v8::Local<'s, v8::Object>,
    ) -> Option<crate::content_security_policy::ContentSecurityPolicySource> {
        self.local_worker_content_security_policy_source_for_owner(
            policy_owner_dispatch_scope_for_global(scope, global),
        )
    }

    pub(crate) fn object_url_policy_source_for_global<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        global: v8::Local<'s, v8::Object>,
    ) -> Option<crate::blob::ObjectUrlPolicySource> {
        let owner = policy_owner_dispatch_scope_for_global(scope, global);
        let snapshot = self.owner_document_policy(owner)?;
        Some(crate::blob::ObjectUrlPolicySource {
            content_security_policy: self
                .local_worker_content_security_policy_source_for_owner(owner)?,
            referrer_policy: snapshot.policy_container.referrer_policy.clone(),
            document_meta_referrer_policy: snapshot
                .document_handle
                .and_then(|document| self.dom_host().node(document))
                .and_then(moli_dom::native::Node::as_document)
                .map(moli_dom::native::Document::meta_referrer_policy_source),
        })
    }

    pub(crate) fn document_permissions_policy_for_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<crate::permissions_policy::DocumentPermissionsPolicy> {
        if let OwnerDispatchScope::Child(handle) = owner {
            // The frame owner has already intersected the embedding policy.
            return self
                .frame_owner_current_child_snapshot(handle)
                .map(|snapshot| {
                    snapshot
                        .settings
                        .document_policy_container
                        .permissions_policy
                });
        }
        Some(
            self.policy_container_for_owner(owner)?
                .permissions_policy
                .clone(),
        )
    }

    pub(crate) fn owner_allows_downloads(&self, owner: OwnerDispatchScope) -> bool {
        self.policy_container_for_owner(owner)
            .is_some_and(|policy| policy.sandbox.allows_downloads)
    }

    pub(crate) fn current_document_allows_downloads(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> bool {
        self.owner_allows_downloads(self.entered_owner_dispatch_scope(scope))
    }

    pub(crate) fn document_allows_downloads_for_handle(&self, handle: DomHandle) -> bool {
        self.owner_dispatch_scope_for_node(handle)
            .is_some_and(|owner| self.owner_allows_downloads(owner))
    }

    pub(crate) fn document_permissions_policy_for_document_handle(
        &self,
        document: DomHandle,
    ) -> Option<crate::permissions_policy::DocumentPermissionsPolicy> {
        let owner = self.owner_dispatch_scope_for_node(document)?;
        if let OwnerDispatchScope::Child(handle) = owner {
            let snapshot = self.frame_owner_current_child_snapshot(handle)?;
            return (snapshot.document_handle == document).then_some(
                snapshot
                    .settings
                    .document_policy_container
                    .permissions_policy,
            );
        }
        self.document_permissions_policy_for_owner(owner)
    }

    // Read the committed owner's security origin, including inherited blank
    // documents and sandboxing. A pending navigation's URL is not authority.
    pub(crate) fn document_security_origin(&self, document: DomHandle) -> url::Origin {
        if document == self.document_handle() && self.document_sandbox_policy().forces_opaque_origin
        {
            return url::Origin::new_opaque();
        }
        if let Some(child) = self.child_browsing_context_host_for_document_handle(document) {
            return self
                .child_document_security_origin(child)
                .unwrap_or_else(url::Origin::new_opaque);
        }
        let serialized = (document == self.document_handle())
            .then(|| {
                self.frame_owner_store
                    .current_main_owner_snapshot()
                    .map(|owner| owner.settings.origin)
            })
            .flatten()
            .or_else(|| {
                self.lightweight_popup_id_for_document_handle(document)
                    .and_then(|popup| self.lightweight_popup_origin(popup))
            });
        serialized.map_or_else(
            || self.document_url_for_handle(document).origin(),
            |origin| security_origin_from_serialized(&origin),
        )
    }

    // Commit observers run before the adapter updates its Document-handle map.
    pub(crate) fn child_document_security_origin(&self, child: DomHandle) -> Option<url::Origin> {
        let owner = self.frame_owner_store.current_child_owner_snapshot(child)?;
        Some(
            if owner
                .settings
                .document_policy_container
                .sandbox
                .forces_opaque_origin
            {
                url::Origin::new_opaque()
            } else {
                security_origin_from_serialized(&owner.settings.origin)
            },
        )
    }

    pub(crate) fn trusted_types_for_script_requirements_for_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<TrustedTypesForScriptRequirements> {
        let snapshot = self.owner_document_policy(owner)?;
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        Some(
            unsafe { &*self.document_runtime }.trusted_types_for_script_requirements_for_document(
                snapshot.document_handle,
                &snapshot.policy_container.response_content_security_policies,
                &snapshot
                    .policy_container
                    .response_content_security_report_only_policies,
                &snapshot
                    .policy_container
                    .content_security_reporting_endpoints,
            ),
        )
    }

    pub(crate) fn trusted_types_for_script_requirements_for_global<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        global: v8::Local<'s, v8::Object>,
    ) -> TrustedTypesForScriptRequirements {
        self.trusted_types_for_script_requirements_for_owner(
            policy_owner_dispatch_scope_for_global(scope, global),
        )
        .unwrap_or_default()
    }

    fn trusted_types_sink_csp_violations_for_owner(
        &self,
        owner: OwnerDispatchScope,
        sink: &str,
        sample: &str,
    ) -> Vec<DocumentContentSecurityPolicyViolation> {
        let Some(snapshot) = self.owner_document_policy(owner) else {
            return Vec::new();
        };
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        unsafe { &*self.document_runtime }.trusted_types_sink_csp_violations_for_document(
            snapshot.document_handle,
            &snapshot.document_url,
            &snapshot.policy_container.response_content_security_policies,
            &snapshot
                .policy_container
                .response_content_security_report_only_policies,
            &snapshot
                .policy_container
                .content_security_reporting_endpoints,
            sink,
            sample,
        )
    }

    /// Run the target Document checks immediately before a `javascript:` URL
    /// executes. Source-context admission checks may already have happened at
    /// the navigation API boundary; this is the Chromium-style target check
    /// shared by top-level, child-frame, and lightweight-popup executors.
    pub(crate) fn prepare_javascript_url_source_for_execution<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        source: &str,
    ) -> Option<String> {
        let csp_source = format!("javascript:{source}");
        if !self.allows_inline_javascript_navigation_by_csp(scope, owner, &csp_source) {
            return None;
        }

        let requirements = self.trusted_types_for_script_requirements_for_owner(owner)?;
        let check = crate::context_bootstrap::check_javascript_url_trusted_types(
            scope,
            source,
            requirements,
        );
        if check.violated {
            let host_ptr: *mut PageScriptHost = self;
            self.dispatch_trusted_types_sink_csp_violation_event_for_owner_without_stack_best_effort(
                scope,
                host_ptr,
                owner,
                JAVASCRIPT_URL_TRUSTED_TYPES_SINK,
                source,
            );
        }
        check.source
    }

    pub(crate) fn cross_origin_embedder_policy(
        &self,
    ) -> crate::cross_origin_isolation::CrossOriginEmbedderPolicy {
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        unsafe { &*self.document_runtime }.cross_origin_embedder_policy()
    }

    pub(crate) fn document_isolation_policy(
        &self,
    ) -> crate::cross_origin_isolation::DocumentIsolationPolicy {
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        unsafe { &*self.document_runtime }.document_isolation_policy()
    }

    pub(crate) fn cross_origin_isolated(&self) -> bool {
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        unsafe { &*self.document_runtime }.cross_origin_isolated()
    }

    pub(crate) fn window_cross_origin_isolated(&self, owner: OwnerDispatchScope) -> bool {
        self.window_policy_container(owner).is_some_and(|policy| {
            policy.allows_cross_origin_isolation()
                && self.window_agent_cluster_is_cross_origin_isolated_with_policy(owner, &policy)
        })
    }

    /// Permissions Policy can hide the public capability without changing the
    /// agent cluster's isolation mode, including its document.domain restriction.
    pub(super) fn window_agent_cluster_is_cross_origin_isolated(
        &self,
        owner: OwnerDispatchScope,
    ) -> bool {
        self.window_policy_container(owner).is_some_and(|policy| {
            self.window_agent_cluster_is_cross_origin_isolated_with_policy(owner, &policy)
        })
    }

    fn window_policy_container(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<std::borrow::Cow<'_, DocumentPolicyContainer>> {
        use std::borrow::Cow;

        match owner {
            OwnerDispatchScope::Top => Some(Cow::Borrowed(self.document_policy_container())),
            OwnerDispatchScope::LightweightPopup(id) => self
                .lightweight_popup_policy_container(id)
                .map(Cow::Borrowed),
            OwnerDispatchScope::Child(handle) => self
                .child_browsing_context_policy_container_snapshot(handle)
                .map(Cow::Owned),
        }
    }

    fn window_agent_cluster_is_cross_origin_isolated_with_policy(
        &self,
        owner: OwnerDispatchScope,
        policy: &DocumentPolicyContainer,
    ) -> bool {
        if policy
            .document_isolation_policy
            .enables_cross_origin_isolation()
        {
            return policy.cross_origin_isolated;
        }
        let OwnerDispatchScope::Child(handle) = owner else {
            return policy.cross_origin_isolated;
        };
        if !policy
            .cross_origin_embedder_policy
            .enables_cross_origin_isolation()
            && !policy.credentialless
        {
            return false;
        }
        // COOP chooses the top-level group's mode. A COEP child, or a
        // credentialless Document exempt from COEP embedding checks, joins it.
        // A child's own COOP cannot isolate an otherwise ordinary group.
        match self.child_browsing_context_root_scope(handle) {
            Some(OwnerDispatchScope::Top) => self.document_policy_container().coop_coep_isolation,
            Some(OwnerDispatchScope::LightweightPopup(id)) => self
                .lightweight_popup_policy_container(id)
                .is_some_and(|root| root.coop_coep_isolation),
            _ => false,
        }
    }

    pub(super) fn window_agent_cluster(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<crate::agent_cluster::AgentClusterIdentity> {
        let policy = self.window_policy_container(owner)?;
        let origin = self.window_document_origin(owner)?;
        self.window_agent_cluster_for_policy(owner, &policy, origin)
    }

    pub(super) fn window_agent_cluster_for_policy(
        &self,
        owner: OwnerDispatchScope,
        policy: &DocumentPolicyContainer,
        origin: String,
    ) -> Option<crate::agent_cluster::AgentClusterIdentity> {
        use crate::agent_cluster::{AgentClusterIdentity, WindowAgentClusterIsolation};

        if origin == "null"
            || !self.window_agent_cluster_is_cross_origin_isolated_with_policy(owner, policy)
        {
            return None;
        }
        let isolation = if policy
            .document_isolation_policy
            .enables_cross_origin_isolation()
        {
            WindowAgentClusterIsolation::DocumentIsolation
        } else {
            let isolation_origin = match owner {
                OwnerDispatchScope::Child(handle) => {
                    self.window_document_origin(self.child_browsing_context_root_scope(handle)?)?
                }
                OwnerDispatchScope::Top | OwnerDispatchScope::LightweightPopup(_) => origin.clone(),
            };
            if isolation_origin == "null" {
                return None;
            }
            WindowAgentClusterIsolation::CoopCoep { isolation_origin }
        };
        Some(AgentClusterIdentity::window(
            self.browser_context_runtime().storage_partition_identity(),
            origin,
            isolation,
        ))
    }

    pub(crate) fn check_top_document_subresource_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        request_url: &url::Url,
        kind: DocumentSubresourceCspKind,
    ) -> DocumentCspOutcome {
        if policy_owner_dispatch_scope(scope) != OwnerDispatchScope::Top {
            return DocumentCspOutcome::SkippedNonTopContext;
        }
        let (report_only_violation, enforced_violation) = self
            .document_subresource_csp_check(request_url, kind)
            .into_violations();
        let host_ptr: *mut PageScriptHost = self;
        for violation in report_only_violation.iter().chain(&enforced_violation) {
            self.dispatch_content_security_policy_violation_event_best_effort(
                scope, host_ptr, violation,
            );
        }
        match enforced_violation.into_iter().next() {
            Some(violation) => DocumentCspOutcome::Blocked(violation),
            None => DocumentCspOutcome::Allowed,
        }
    }

    pub(crate) fn check_element_subresource_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        element: DomHandle,
        request_url: &url::Url,
        kind: DocumentSubresourceCspKind,
    ) -> DocumentCspOutcome {
        let Some(owner) = self.owner_dispatch_scope_for_node(element) else {
            return DocumentCspOutcome::Allowed;
        };
        let Some(snapshot) = self.owner_document_policy(owner) else {
            return DocumentCspOutcome::Allowed;
        };
        // The element's Document owns this request even when a different
        // Window's script changes its source or queues the update microtask.
        // SAFETY: this host and its DocumentRuntime are owned by the same ScriptVm.
        let (report_only_violation, enforced_violation) = unsafe { &*self.document_runtime }
            .document_subresource_csp_check_for_document(
                snapshot.document_handle,
                &snapshot.document_url,
                snapshot.policy_container,
                request_url,
                kind,
            )
            .into_violations();
        for violation in report_only_violation.iter().chain(&enforced_violation) {
            self.queue_subresource_content_security_policy_violation_task(
                scope, owner, element, violation,
            );
        }
        match enforced_violation.into_iter().next() {
            Some(violation) => DocumentCspOutcome::Blocked(violation),
            None => DocumentCspOutcome::Allowed,
        }
    }

    pub(crate) fn allows_inline_event_handler_by_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        element: Option<DomHandle>,
        source: &str,
    ) -> bool {
        self.allows_inline_source_by_csp(
            scope,
            owner,
            element,
            ContentSecurityPolicyNonUrlKind::DocumentInlineEventHandler,
            source,
        )
    }

    pub(crate) fn allows_inline_style_attribute_by_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        element: DomHandle,
        source: &str,
    ) -> bool {
        self.allows_inline_source_by_csp(
            scope,
            owner,
            Some(element),
            ContentSecurityPolicyNonUrlKind::DocumentInlineStyleAttribute,
            source,
        )
    }

    pub(crate) fn allows_streamed_external_script_by_csp(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner: OwnerDispatchScope,
        script: &crate::planning::PreparedScript,
        url: &Url,
        redirect: ContentSecurityPolicyRedirectStatus,
    ) -> bool {
        let Some(snapshot) = self.owner_document_policy_snapshot(owner) else {
            return false;
        };
        let policy = &snapshot.policy_container;
        let document_url = policy
            .content_security_policy_self_url
            .as_ref()
            .unwrap_or(&snapshot.document_url);
        let runtime = unsafe { &*self.document_runtime };
        if runtime.bypass_content_security_policy() {
            return true;
        }
        let nonce = script.fetch_metadata.nonce.as_deref();
        let report = runtime
            .script_element_request_csp_report_only_violation_for_document_with_redirect_status(
                document_url,
                &policy.response_content_security_report_only_policies,
                &policy.content_security_reporting_endpoints,
                url,
                redirect,
                nonce,
            );
        let enforced = runtime
            .script_element_request_csp_violation_for_document_with_redirect_status(
                snapshot.document_handle,
                document_url,
                &policy.response_content_security_policies,
                &policy.content_security_reporting_endpoints,
                url,
                redirect,
                nonce,
            );
        for violation in report.iter().chain(&enforced) {
            self.queue_content_security_policy_violation_task(
                scope,
                owner,
                Some(script.node_id),
                violation,
            );
        }
        enforced.is_none()
    }

    pub(crate) fn allows_inline_script_element_by_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        script: DomHandle,
        source: &str,
        request: ContentSecurityPolicyScriptElementRequest<'_>,
    ) -> bool {
        let Some(check) = self.inline_script_element_csp_check_for_owner(owner, source, request)
        else {
            return true;
        };
        // SAFETY: the Host and its DocumentRuntime share one ScriptVm. The
        // parser position map also contains child Document script handoffs.
        let parser_position = unsafe { &*self.document_runtime }
            .parser_script_start_position(script)
            .map(|position| {
                (
                    i32::try_from(position.line).unwrap_or(i32::MAX),
                    i32::try_from(position.column).unwrap_or(i32::MAX),
                )
            });
        self.report_inline_csp_check(scope, owner, Some(script), check, parser_position)
    }

    pub(crate) fn allows_inline_style_element_by_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        element: DomHandle,
        source: &str,
        request: ContentSecurityPolicyStyleElementRequest<'_>,
    ) -> bool {
        let Some(snapshot) = self.owner_document_policy(owner) else {
            return true;
        };
        // SAFETY: the Host and its DocumentRuntime share one ScriptVm.
        let check = unsafe { &*self.document_runtime }.inline_style_element_csp_check_for_document(
            snapshot.document_handle,
            &snapshot.document_url,
            snapshot.policy_container,
            source,
            request,
        );
        self.report_inline_csp_check(scope, owner, Some(element), check, None)
    }

    pub(crate) fn allows_inline_javascript_navigation_by_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        source: &str,
    ) -> bool {
        self.allows_inline_source_by_csp(
            scope,
            owner,
            None,
            ContentSecurityPolicyNonUrlKind::DocumentInlineNavigation,
            source,
        )
    }

    /// Attribute navigation is initiated by the frame element's Document.
    /// Check that policy at admission, before the deferred target-realm check;
    /// later policy changes and Window getter reads cannot repeat this check.
    pub(crate) fn allows_child_frame_attribute_navigation_by_csp(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        element: DomHandle,
        url: &Url,
    ) -> bool {
        if url.scheme() != "javascript" || !self.child_browsing_contexts.contains_key(&element) {
            return true;
        }
        let Some(owner) = self.owner_dispatch_scope_for_node(element) else {
            return true;
        };
        self.allows_inline_source_by_csp(
            scope,
            owner,
            Some(element),
            ContentSecurityPolicyNonUrlKind::DocumentInlineNavigation,
            &crate::javascript_url::csp_source(url),
        )
    }

    fn allows_inline_source_by_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        element: Option<DomHandle>,
        kind: ContentSecurityPolicyNonUrlKind,
        source: &str,
    ) -> bool {
        let Some(check) = self.inline_source_csp_check_for_owner(owner, kind, source) else {
            // Deliberately fail open only while a child or lightweight popup
            // has no active document URL/policy context (for example during a
            // navigation swap). CSP is document-scoped: applying the top-level
            // or the previous document's policy here would enforce the wrong
            // owner. Committed documents must always produce a check.
            return true;
        };
        self.report_inline_csp_check(scope, owner, element, check, None)
    }

    fn report_inline_csp_check(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner: OwnerDispatchScope,
        element: Option<DomHandle>,
        check: DocumentContentSecurityPolicyCheck,
        parser_position: Option<(i32, i32)>,
    ) -> bool {
        let (mut report_only_violations, mut enforced_violations) = check.into_violations();
        if report_only_violations.is_empty() && enforced_violations.is_empty() {
            return true;
        }
        // Freeze the initiating JavaScript location before the reporting task
        // runs. Inspector-owned evaluation may not have a V8 stack to inspect.
        let location = (!self.active_inspector_dispatch)
            .then(|| current_script_violation_location(scope))
            .flatten();
        for violation in report_only_violations
            .iter_mut()
            .chain(&mut enforced_violations)
        {
            if let Some((source_file, line, column)) = &location {
                violation.source_file.clone_from(source_file);
                violation.line_number = *line;
                violation.column_number = *column;
            }
            if let Some((line, column)) = parser_position {
                violation.line_number = line;
                violation.column_number = column;
            }
            self.queue_content_security_policy_violation_task(scope, owner, element, violation);
        }
        enforced_violations.is_empty()
    }

    pub(crate) fn inline_source_csp_check_for_owner(
        &self,
        owner: OwnerDispatchScope,
        kind: ContentSecurityPolicyNonUrlKind,
        source: &str,
    ) -> Option<DocumentContentSecurityPolicyCheck> {
        let snapshot = self.owner_document_policy(owner)?;
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        Some(
            unsafe { &*self.document_runtime }.inline_source_csp_check_for_document(
                snapshot.document_handle,
                &snapshot.document_url,
                &snapshot.policy_container.response_content_security_policies,
                &snapshot
                    .policy_container
                    .response_content_security_report_only_policies,
                &snapshot
                    .policy_container
                    .content_security_reporting_endpoints,
                kind,
                source,
            ),
        )
    }

    pub(crate) fn inline_script_element_csp_check_for_owner(
        &self,
        owner: OwnerDispatchScope,
        source: &str,
        request: ContentSecurityPolicyScriptElementRequest<'_>,
    ) -> Option<DocumentContentSecurityPolicyCheck> {
        let snapshot = self.owner_document_policy(owner)?;
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        Some(
            unsafe { &*self.document_runtime }.inline_script_element_csp_check_for_document(
                snapshot.document_handle,
                &snapshot.document_url,
                &snapshot.policy_container.response_content_security_policies,
                &snapshot
                    .policy_container
                    .response_content_security_report_only_policies,
                &snapshot
                    .policy_container
                    .content_security_reporting_endpoints,
                source,
                request,
            ),
        )
    }

    pub(crate) fn entered_owner_dispatch_scope(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> OwnerDispatchScope {
        let context = scope.get_entered_or_microtask_context();
        if let Some(identity) = self.window_execution_context_identity_for_access_check(context) {
            return identity.dispatch_scope();
        }
        if let Some(handle) = entered_child_window_handle(scope) {
            return OwnerDispatchScope::Child(handle);
        }
        if let Some(popup_id) = active_lightweight_popup_id(scope) {
            return OwnerDispatchScope::LightweightPopup(popup_id);
        }
        OwnerDispatchScope::Top
    }

    pub(crate) fn check_document_connect_csp_for_owner<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        document_url: &url::Url,
        request_url: &url::Url,
    ) -> DocumentCspOutcome {
        self.check_document_connect_csp_for_owner_with_redirect_status(
            scope,
            owner,
            document_url,
            request_url,
            ContentSecurityPolicyRedirectStatus::NoRedirect,
        )
    }

    pub(crate) fn check_document_connect_csp_for_owner_with_script_location<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        document_url: &url::Url,
        request_url: &url::Url,
    ) -> DocumentCspOutcome {
        let Some(check) = self.document_connect_csp_check_for_owner_with_redirect_status(
            owner,
            document_url,
            request_url,
            ContentSecurityPolicyRedirectStatus::NoRedirect,
        ) else {
            return DocumentCspOutcome::Allowed;
        };
        self.queue_document_connect_csp_check_with_script_location(scope, owner, check)
    }

    pub(crate) fn queue_document_connect_csp_check_with_script_location<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        check: DocumentContentSecurityPolicyCheck,
    ) -> DocumentCspOutcome {
        if check.has_no_violations() {
            return DocumentCspOutcome::Allowed;
        }
        let location =
            crate::content_security_policy::ContentSecurityPolicySourceLocation::capture(scope);
        let (mut reports, mut enforced) = check.into_violations();
        for violation in enforced.iter_mut().chain(&mut reports) {
            location.apply_to(violation);
            self.queue_content_security_policy_violation_task(scope, owner, None, violation);
        }
        match enforced.into_iter().next() {
            Some(violation) => DocumentCspOutcome::Blocked(violation),
            None => DocumentCspOutcome::Allowed,
        }
    }

    pub(crate) fn check_worker_script_csp_for_owner(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner: OwnerDispatchScope,
        script_url: &Url,
    ) -> DocumentCspOutcome {
        let Some(document) = self.owner_document_policy(owner) else {
            return DocumentCspOutcome::Allowed;
        };
        let Some(policy) = self.document_connect_policy_snapshot_for_owner(owner) else {
            return DocumentCspOutcome::Allowed;
        };
        let check = policy
            .for_resource_kind(ContentSecurityPolicyResourceKind::WorkerConstructor)
            .check_url(
                &document.document_url,
                script_url,
                ContentSecurityPolicyRedirectStatus::NoRedirect,
            );
        self.queue_document_connect_csp_check_with_script_location(scope, owner, check)
    }

    pub(crate) fn check_document_connect_csp_for_owner_with_redirect_status<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        document_url: &url::Url,
        request_url: &url::Url,
        redirect_status: ContentSecurityPolicyRedirectStatus,
    ) -> DocumentCspOutcome {
        let Some(check) = self.document_connect_csp_check_for_owner_with_redirect_status(
            owner,
            document_url,
            request_url,
            redirect_status,
        ) else {
            return DocumentCspOutcome::Allowed;
        };
        self.dispatch_document_connect_csp_check(scope, owner, check)
    }

    fn dispatch_document_connect_csp_check<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        check: DocumentContentSecurityPolicyCheck,
    ) -> DocumentCspOutcome {
        let (reports, enforced) = check.into_violations();

        for violation in reports.iter().chain(&enforced) {
            self.queue_content_security_policy_violation_task(scope, owner, None, violation);
        }
        match enforced.into_iter().next() {
            Some(violation) => DocumentCspOutcome::Blocked(violation),
            None => DocumentCspOutcome::Allowed,
        }
    }

    fn document_connect_csp_check_for_owner_with_redirect_status(
        &self,
        owner: OwnerDispatchScope,
        document_url: &url::Url,
        request_url: &url::Url,
        redirect_status: ContentSecurityPolicyRedirectStatus,
    ) -> Option<DocumentContentSecurityPolicyCheck> {
        let policy = self.document_connect_policy_snapshot_for_owner(owner)?;
        Some(policy.check_url(document_url, request_url, redirect_status))
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn document_connect_csp_allows_for_owner(
        &self,
        owner: OwnerDispatchScope,
        document_url: &url::Url,
        request_url: &url::Url,
    ) -> bool {
        self.document_connect_csp_check_for_owner_with_redirect_status(
            owner,
            document_url,
            request_url,
            ContentSecurityPolicyRedirectStatus::NoRedirect,
        )
        .map(|check| check.into_violations().1.is_empty())
        .unwrap_or(true)
    }

    pub(in crate::native_bridge::context_host) fn frame_navigation_csp_violation(
        &self,
        frame_handle: DomHandle,
        request_url: &url::Url,
        initiator: ChildDocumentNavigationInitiator,
    ) -> Option<DocumentContentSecurityPolicyViolation> {
        let owner = self.owner_dispatch_scope_for_node(frame_handle)?;
        let snapshot = self.owner_document_policy(owner)?;
        if self
            .dom_host()
            .is_html_element_named(frame_handle, "object")
            || self.dom_host().is_html_element_named(frame_handle, "embed")
        {
            if self.bypass_content_security_policy()
                || (initiator == ChildDocumentNavigationInitiator::FrameOwnerElement
                    && self.embedded_content_request_was_csp_checked(frame_handle, request_url))
            {
                return None;
            }
            return unsafe { &*self.document_runtime }
                .document_subresource_csp_check_for_document(
                    snapshot.document_handle,
                    &snapshot.document_url,
                    snapshot.policy_container,
                    request_url,
                    DocumentSubresourceCspKind::Object,
                )
                .into_violations()
                .1
                .into_iter()
                .next();
        }
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        unsafe { &*self.document_runtime }.document_frame_csp_violation_for_document(
            snapshot.document_handle,
            &snapshot.document_url,
            &snapshot.policy_container.response_content_security_policies,
            &snapshot
                .policy_container
                .content_security_reporting_endpoints,
            request_url,
        )
    }

    pub(in crate::native_bridge::context_host) fn frame_navigation_csp_report_only_violation(
        &self,
        frame_handle: DomHandle,
        request_url: &url::Url,
        initiator: ChildDocumentNavigationInitiator,
    ) -> Option<DocumentContentSecurityPolicyViolation> {
        let owner = self.owner_dispatch_scope_for_node(frame_handle)?;
        let snapshot = self.owner_document_policy(owner)?;
        if self
            .dom_host()
            .is_html_element_named(frame_handle, "object")
            || self.dom_host().is_html_element_named(frame_handle, "embed")
        {
            if self.bypass_content_security_policy()
                || (initiator == ChildDocumentNavigationInitiator::FrameOwnerElement
                    && self.embedded_content_request_was_csp_checked(frame_handle, request_url))
            {
                return None;
            }
            return unsafe { &*self.document_runtime }
                .document_subresource_csp_check_for_document(
                    snapshot.document_handle,
                    &snapshot.document_url,
                    snapshot.policy_container,
                    request_url,
                    DocumentSubresourceCspKind::Object,
                )
                .into_violations()
                .0
                .into_iter()
                .next();
        }
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        unsafe { &*self.document_runtime }.document_frame_csp_report_only_violation_for_document(
            &snapshot.document_url,
            &snapshot
                .policy_container
                .response_content_security_report_only_policies,
            &snapshot
                .policy_container
                .content_security_reporting_endpoints,
            request_url,
        )
    }

    pub(crate) fn allows_eval_code_generation_by_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        allow_trusted_types_eval: bool,
        source: Option<&str>,
    ) -> bool {
        let owner = policy_owner_dispatch_scope(scope);
        let Some(check) = self.non_url_csp_check_for_owner(
            owner,
            if allow_trusted_types_eval {
                ContentSecurityPolicyNonUrlKind::TrustedTypesEval
            } else {
                ContentSecurityPolicyNonUrlKind::Eval
            },
            source,
        ) else {
            return true;
        };
        self.apply_code_generation_csp_check(scope, owner, check, true)
    }

    pub(crate) fn allows_wasm_code_generation_by_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> bool {
        let owner = policy_owner_dispatch_scope(scope);
        let Some(check) = self.non_url_csp_check_for_owner(
            owner,
            ContentSecurityPolicyNonUrlKind::WasmEval,
            None,
        ) else {
            return true;
        };
        self.apply_code_generation_csp_check(scope, owner, check, false)
    }

    fn non_url_csp_check_for_owner(
        &self,
        owner: OwnerDispatchScope,
        kind: ContentSecurityPolicyNonUrlKind,
        source: Option<&str>,
    ) -> Option<DocumentContentSecurityPolicyCheck> {
        let snapshot = self.owner_document_policy(owner)?;
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        Some(
            unsafe { &*self.document_runtime }.non_url_csp_check_for_document(
                snapshot.document_handle,
                &snapshot.document_url,
                &snapshot.policy_container.response_content_security_policies,
                &snapshot
                    .policy_container
                    .response_content_security_report_only_policies,
                &snapshot
                    .policy_container
                    .content_security_reporting_endpoints,
                kind,
                source,
            ),
        )
    }

    fn apply_code_generation_csp_check<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        owner: OwnerDispatchScope,
        check: DocumentContentSecurityPolicyCheck,
        include_call_location: bool,
    ) -> bool {
        let (mut report_only_violation, mut enforced_violation) = check.into_violations();
        if report_only_violation.is_empty() && enforced_violation.is_empty() {
            return true;
        }
        if include_call_location
            && let Some((source_file, line_number, column_number)) =
                current_script_violation_location(scope)
        {
            for violation in [&mut report_only_violation, &mut enforced_violation]
                .into_iter()
                .flatten()
            {
                violation.source_file = source_file.clone();
                violation.line_number = line_number;
                violation.column_number = column_number;
            }
        }
        let allowed = enforced_violation.is_empty();
        for violation in report_only_violation.iter().chain(&enforced_violation) {
            self.queue_content_security_policy_violation_task(scope, owner, None, violation);
        }
        allowed
    }

    pub(crate) fn child_wasm_eval_csp_violation(
        &self,
        handle: DomHandle,
    ) -> Option<DocumentContentSecurityPolicyViolation> {
        self.non_url_csp_check_for_owner(
            OwnerDispatchScope::Child(handle),
            ContentSecurityPolicyNonUrlKind::WasmEval,
            None,
        )?
        .into_violations()
        .1
        .into_iter()
        .next()
    }

    pub(crate) fn isolated_world_trusted_types_policy(
        &self,
        context: v8::Local<'_, v8::Context>,
    ) -> Option<std::rc::Rc<IsolatedWorldTrustedTypesPolicy>> {
        let snapshot = context.get_slot::<IsolatedWorldTrustedTypesPolicy>();
        // A preload may run before DevTools sets a policy for this world.
        // Cache only explicit policies (including the empty one), so a document
        // fallback never hides a policy subsequently set through another frame.
        #[cfg(feature = "devtools")]
        let snapshot = snapshot.or_else(|| {
            let world = context.get_slot::<super::IsolatedWindowWorld>()?;
            let policy = self
                .isolated_world_policies
                .get(world.devtools_session.as_ref()?)?
                .get(&world.name)?
                .clone();
            context.set_slot(policy.clone());
            Some(policy)
        });
        snapshot
    }

    pub(crate) fn allows_trusted_type_policy_name_by_csp<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        policy_name: &str,
        is_duplicate: bool,
    ) -> bool {
        if let Some(policy) = self.isolated_world_trusted_types_policy(scope.get_current_context())
        {
            return moli_csp::content_security_policy_allows_trusted_type_policy_name(
                &policy.0,
                policy_name,
            );
        }
        let owner = policy_owner_dispatch_scope(scope);
        let Some(snapshot) = self.owner_document_policy(owner) else {
            // A context between documents has no policy owner to report
            // against; applying another document's CSP would enforce the
            // wrong policy.
            return true;
        };
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        let mut violations = unsafe { &*self.document_runtime }
            .trusted_type_policy_name_csp_violations_for_document(
                snapshot.document_handle,
                &snapshot.document_url,
                &snapshot.policy_container.response_content_security_policies,
                &snapshot
                    .policy_container
                    .response_content_security_report_only_policies,
                &snapshot
                    .policy_container
                    .content_security_reporting_endpoints,
                policy_name,
                is_duplicate,
            );
        if !self.active_inspector_dispatch
            && let Some((source_file, line_number, column_number)) =
                current_script_violation_location(scope)
        {
            for violation in &mut violations {
                violation.source_file.clone_from(&source_file);
                violation.line_number = line_number;
                violation.column_number = column_number;
            }
        }

        let allowed = !violations
            .iter()
            .any(|violation| violation.disposition == ContentSecurityPolicyDisposition::Enforce);
        // Policy creation reports expose CSP list ordering. Response policy
        // state is partitioned by disposition, with enforce policies modeled
        // before report-only policies, so preserve that order here.
        for violation in violations {
            self.queue_content_security_policy_violation_task(scope, owner, None, &violation);
        }
        allowed
    }

    pub(crate) fn requires_trusted_types_for_script(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> bool {
        self.trusted_types_for_script_requirements(scope)
            .is_enforced()
    }

    pub(crate) fn trusted_types_for_script_requirements(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> TrustedTypesForScriptRequirements {
        if let Some(policy) = self.isolated_world_trusted_types_policy(scope.get_current_context())
        {
            return TrustedTypesForScriptRequirements::enforced_only(
                moli_csp::content_security_policy_requires_trusted_types_for_script(&policy.0),
            );
        }
        self.trusted_types_for_script_requirements_for_owner(policy_owner_dispatch_scope(scope))
            .unwrap_or_default()
    }

    pub(crate) fn allows_trusted_types_eval(&self, scope: &mut v8::PinScope<'_, '_>) -> bool {
        if let Some(policy) = self.isolated_world_trusted_types_policy(scope.get_current_context())
        {
            return moli_csp::content_security_policy_allows_trusted_types_eval(&policy.0);
        }
        let Some(snapshot) = self.owner_document_policy(policy_owner_dispatch_scope(scope)) else {
            return false;
        };
        // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
        unsafe { &*self.document_runtime }.allows_trusted_types_eval_for_document(
            snapshot.document_handle,
            &snapshot.policy_container.response_content_security_policies,
            &snapshot
                .policy_container
                .content_security_reporting_endpoints,
        )
    }

    pub(crate) fn dispatch_content_security_policy_violation_event_best_effort<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        _host_ptr: *mut PageScriptHost,
        violation: &DocumentContentSecurityPolicyViolation,
    ) {
        let owner = policy_owner_dispatch_scope(scope);
        self.queue_content_security_policy_violation_task(scope, owner, None, violation);
    }

    pub(crate) fn dispatch_trusted_types_sink_csp_violation_event_best_effort<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        host_ptr: *mut PageScriptHost,
        sink: &str,
        sample: &str,
    ) {
        let owner = policy_owner_dispatch_scope(scope);
        self.dispatch_trusted_types_sink_csp_violation_event_with_location_best_effort(
            scope, host_ptr, owner, sink, sample, true,
        );
    }

    pub(crate) fn dispatch_trusted_types_sink_csp_violation_event_for_global_best_effort<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        host_ptr: *mut PageScriptHost,
        global: v8::Local<'s, v8::Object>,
        sink: &str,
        sample: &str,
    ) {
        let owner = policy_owner_dispatch_scope_for_global(scope, global);
        self.dispatch_trusted_types_sink_csp_violation_event_with_location_best_effort(
            scope, host_ptr, owner, sink, sample, true,
        );
    }

    /// Dispatches a script-execution sink violation from outside regular JS
    /// execution. V8 can expose a current `StackFrame` in this state while its
    /// source-location accessors are invalid, so this path must not probe it.
    pub(crate) fn dispatch_trusted_types_sink_csp_violation_event_without_stack_best_effort<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        host_ptr: *mut PageScriptHost,
        sink: &str,
        sample: &str,
    ) {
        let owner = policy_owner_dispatch_scope(scope);
        self.dispatch_trusted_types_sink_csp_violation_event_with_location_best_effort(
            scope, host_ptr, owner, sink, sample, false,
        );
    }

    pub(crate) fn dispatch_trusted_types_sink_csp_violation_event_for_owner_without_stack_best_effort<
        's,
    >(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        _host_ptr: *mut PageScriptHost,
        owner: OwnerDispatchScope,
        sink: &str,
        sample: &str,
    ) {
        for violation in self.trusted_types_sink_csp_violations_for_owner(owner, sink, sample) {
            self.queue_content_security_policy_violation_task(scope, owner, None, &violation);
        }
    }

    fn dispatch_trusted_types_sink_csp_violation_event_with_location_best_effort<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        _host_ptr: *mut PageScriptHost,
        owner: OwnerDispatchScope,
        sink: &str,
        sample: &str,
        capture_current_script_location: bool,
    ) {
        let source_location = (capture_current_script_location && !self.active_inspector_dispatch)
            .then(|| current_script_violation_location(scope))
            .flatten();
        for mut violation in self.trusted_types_sink_csp_violations_for_owner(owner, sink, sample) {
            if let Some((source_file, line_number, column_number)) = &source_location {
                violation.source_file.clone_from(source_file);
                violation.line_number = *line_number;
                violation.column_number = *column_number;
            }
            self.queue_content_security_policy_violation_task(scope, owner, None, &violation);
        }
    }

    pub(crate) fn dispatch_child_content_security_policy_violation_event_best_effort<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
        violation: &DocumentContentSecurityPolicyViolation,
    ) {
        self.dispatch_window_csp_violation_best_effort(
            scope,
            OwnerDispatchScope::Child(handle),
            None,
            violation,
            true,
        );
    }

    pub(crate) fn dispatch_lightweight_popup_content_security_policy_violation_event_best_effort(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        popup: u64,
        violation: &DocumentContentSecurityPolicyViolation,
    ) {
        self.dispatch_window_csp_violation_best_effort(
            scope,
            OwnerDispatchScope::LightweightPopup(popup),
            None,
            violation,
            true,
        );
    }

    fn dispatch_window_csp_violation_best_effort(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner: OwnerDispatchScope,
        element: Option<DomHandle>,
        violation: &DocumentContentSecurityPolicyViolation,
        send_report: bool,
    ) {
        if let Some(target) = self.current_window_document_task_target_for_dispatch_scope(owner)
            && let Err(error) =
                self.deliver_window_csp_violation(scope, target, element, violation, send_report)
        {
            tracing::error!(blocked_uri = violation.blocked_uri.as_str(), %error, "securitypolicyviolation dispatch failed");
        }
    }

    /// The caller has validated the exact Document generation. Resolve the
    /// realm only now, and never route a stale violation to a replacement.
    pub(crate) fn deliver_window_csp_violation<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        target: super::WindowDocumentTaskTarget,
        element: Option<DomHandle>,
        violation: &DocumentContentSecurityPolicyViolation,
        send_report: bool,
    ) -> anyhow::Result<()> {
        // Popup Audits belong to their own DevTools target, not the opener.
        if !matches!(
            target.dispatch_scope(),
            OwnerDispatchScope::LightweightPopup(_)
        ) {
            self.record_content_security_policy_inspector_issue(element, violation);
        }
        if send_report {
            crate::network_host::send_content_security_policy_reports_for_window(
                scope, self, target, violation,
            );
        }
        let Some(window) = self.resolve_authorized_window_document_task_context(scope, target)
        else {
            return Ok(());
        };
        let scope = &mut v8::ContextScope::new(scope, window.context);
        let host_ptr = self as *mut Self;
        self.dispatch_csp_violation_in_document(
            scope,
            host_ptr,
            window.document_handle,
            element,
            violation,
        )
    }

    pub(crate) fn dispatch_document_connect_csp_violation_event_for_exact_owner_without_report_best_effort<
        's,
    >(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        host_ptr: *mut PageScriptHost,
        identity: crate::native_bridge::WindowDocumentNetworkRequestIdentity,
        violation: &DocumentContentSecurityPolicyViolation,
    ) {
        if !self.window_document_target_is_current(identity) {
            tracing::debug!(
                document_owner = ?identity.owner(),
                dispatch_scope = ?identity.dispatch_scope(),
                blocked_uri = violation.blocked_uri.as_str(),
                "skipped securitypolicyviolation event for retired source document"
            );
            return;
        }
        match identity.dispatch_scope() {
            OwnerDispatchScope::Top => {
                // SAFETY: PageScriptHost is owned by the ScriptVm that owns this DocumentRuntime.
                unsafe { &mut *self.document_runtime }
                    .queue_content_security_policy_violation_event_without_report_best_effort(
                        scope, host_ptr, violation,
                    );
            }
            _ => {
                if let Err(error) =
                    self.deliver_window_csp_violation(scope, identity, None, violation, false)
                {
                    tracing::error!(%error, "securitypolicyviolation dispatch failed");
                }
            }
        }
    }

    pub(crate) fn dispatch_frame_navigation_csp_violation_event_best_effort<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        frame_handle: DomHandle,
        violation: &DocumentContentSecurityPolicyViolation,
    ) {
        match self.owner_dispatch_scope_for_node(frame_handle) {
            Some(owner @ OwnerDispatchScope::Top) => {
                self.queue_content_security_policy_violation_task(scope, owner, None, violation);
            }
            Some(owner) => {
                self.dispatch_window_csp_violation_best_effort(scope, owner, None, violation, true);
            }
            None => tracing::error!(
                blocked_uri = violation.blocked_uri.as_str(),
                "frame navigation CSP violation had no source document"
            ),
        }
    }

    pub(crate) fn document_csp_violation_metadata(
        &self,
        document: DomHandle,
    ) -> DocumentCspViolationMetadata {
        DocumentCspViolationMetadata {
            response_status: self
                .dom_host()
                .document_source_response_status_for_handle(document)
                .unwrap_or(0),
            referrer: self
                .document_referrer_for_document_handle(document)
                .to_owned(),
        }
    }

    pub(crate) fn document_csp_violation_metadata_for_owner(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<DocumentCspViolationMetadata> {
        let document = match owner {
            OwnerDispatchScope::Top => Some(self.document_handle()),
            OwnerDispatchScope::Child(handle) => {
                self.child_browsing_context_document_handle(handle)
            }
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                self.lightweight_popup_document_handle(popup_id)
            }
        }?;
        Some(self.document_csp_violation_metadata(document))
    }
}
