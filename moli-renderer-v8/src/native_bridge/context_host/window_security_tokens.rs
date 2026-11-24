use super::{
    OwnerDispatchScope, PageScriptHost, WindowEnvironmentSettings,
    WindowExecutionContextAccessPolicy, WindowExecutionContextIdentity,
    WindowExecutionContextOwner,
    child_frames::{ChildAncestorOriginsReferrerPolicy, ChildBrowsingContextEntry},
};
use crate::agent_cluster::AgentClusterIdentity;
use crate::document_runtime::DomHandle;
use std::{cell::RefCell, rc::Rc};

const WINDOW_SECURITY_TOKEN_PREFIX: &str = "moli-window-origin-v1:";
const WINDOW_ISOLATED_WORLD_SECURITY_TOKEN_PREFIX: &str = "moli-window-isolated-origin-v1:";
const WINDOW_CLUSTER_SECURITY_TOKEN_PREFIX: &str = "moli-window-agent-cluster-v1:";
const WINDOW_ISOLATED_CLUSTER_SECURITY_TOKEN_PREFIX: &str =
    "moli-window-isolated-agent-cluster-v1:";

pub(crate) fn window_contexts_allow_access(
    scope: &mut v8::PinScope<'_, '_>,
    accessing_context: v8::Local<'_, v8::Context>,
    accessed_context: v8::Local<'_, v8::Context>,
) -> bool {
    if accessing_context == accessed_context
        || accessing_context
            .get_security_token(scope)
            .strict_equals(accessed_context.get_security_token(scope))
    {
        return true;
    }
    let Some(accessing_host_ptr) =
        crate::util::context_host_ptr_from_context_slot(accessing_context)
    else {
        return false;
    };
    let Some(accessed_host_ptr) = crate::util::context_host_ptr_from_context_slot(accessed_context)
    else {
        return false;
    };
    let host = unsafe { &*accessing_host_ptr };
    let accessed_host = unsafe { &*accessed_host_ptr };
    let accessing_identity = host
        .window_execution_context_identity_for_access_check(accessing_context)
        .filter(|identity| host.window_execution_context_identity_is_current(*identity));
    let accessed_identity = accessed_host
        .window_execution_context_identity_for_access_check(accessed_context)
        .filter(|identity| accessed_host.window_execution_context_identity_is_current(*identity));
    if let (Some(accessing), Some(accessed)) = (accessing_identity, accessed_identity) {
        return if accessing_host_ptr == accessed_host_ptr {
            host.window_execution_context_can_access(accessing, accessed)
        } else {
            host.window_execution_context_can_access_other_host(accessing, accessed_host, accessed)
        };
    }
    if accessing_host_ptr == accessed_host_ptr {
        // Domain state survives execution retirement, without granting a task route.
        return host.window_context_origins_allow_access(accessing_context, accessed_context);
    }
    accessing_identity.is_none()
        && accessed_identity.is_some_and(|accessed| {
            accessing_context
                .get_slot::<super::WindowEnvironmentSettings>()
                .is_some_and(|settings| {
                    settings.can_access_current_window(host, accessed_host, accessed)
                })
        })
}

#[derive(Clone, Default)]
pub(crate) struct DocumentDomainState(Rc<DocumentDomainStateData>);

#[derive(Default)]
struct DocumentDomainStateData {
    value: RefCell<Option<String>>,
    contexts: RefCell<Vec<v8::Weak<v8::Context>>>,
}

impl std::fmt::Debug for DocumentDomainState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("DocumentDomainState")
            .field(&self.get())
            .finish()
    }
}

impl DocumentDomainState {
    pub(crate) fn from_origin(origin: &WindowAccessOrigin) -> Self {
        let state = Self::default();
        if let WindowAccessOrigin::Tuple {
            document_domain: Some(domain),
            ..
        } = origin
        {
            state.set(domain.clone());
        }
        state
    }

    pub(crate) fn get(&self) -> Option<String> {
        self.0.value.borrow().clone()
    }

    pub(super) fn set(&self, domain: String) {
        *self.0.value.borrow_mut() = Some(domain);
    }

    fn register_context(
        &self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        context: v8::Local<'_, v8::Context>,
    ) {
        let mut contexts = self.0.contexts.borrow_mut();
        contexts.retain(|weak| {
            weak.to_local(scope)
                .is_some_and(|current| current != context)
        });
        contexts.push(v8::Weak::new(scope, context));
    }

    fn invalidate_context_tokens(&self, scope: &mut v8::PinScope<'_, '_>) {
        // Inherited origins can still be shared with a retired realm. Its old
        // tuple token must not bypass the changed origin-domain check. Weak
        // handles keep this propagation independent of execution registrations.
        self.0.contexts.borrow_mut().retain(|weak| {
            let Some(context) = weak.to_local(scope) else {
                return false;
            };
            let shares_domain = context
                .get_slot::<WindowContextSecurityOrigin>()
                .as_deref()
                .and_then(|origin| origin.domain.as_ref())
                .is_some_and(|domain| Rc::ptr_eq(&self.0, &domain.0));
            if shares_domain {
                context.use_default_security_token();
            }
            shares_domain
        });
    }
}

struct WindowContextSecurityOrigin {
    origin: WindowAccessOrigin,
    domain: Option<DocumentDomainState>,
    access_policy: WindowExecutionContextAccessPolicy,
    agent_cluster: Option<AgentClusterIdentity>,
}

/// The origin of a particular LocalWindow, including virtual popup realms.
/// Retained bindings keep this identity when a browsing context navigates.
#[derive(Clone)]
pub(crate) struct WindowSecurityOrigin(WindowSecurityOriginSource);

/// Immutable origin identity for native capabilities. Origin-domain relaxation
/// does not alter this key, and opaque identities include their host namespace.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WindowOriginKey {
    Tuple(String),
    Opaque {
        browser_context: String,
        profile_partition: String,
        namespace: moli_storage_key::OpaqueOriginNonce,
        owner: WindowExecutionContextOwner,
    },
}

#[derive(Clone)]
enum WindowSecurityOriginSource {
    Context(Rc<WindowContextSecurityOrigin>),
    Popup(Rc<RefCell<PopupWindowSecurityOrigin>>),
}

pub(super) struct PopupWindowSecurityOrigin {
    pub(super) origin: WindowAccessOrigin,
    pub(super) domain: DocumentDomainState,
    pub(super) agent_cluster: Option<AgentClusterIdentity>,
}

impl PopupWindowSecurityOrigin {
    pub(super) fn current_origin(&self) -> WindowAccessOrigin {
        let mut origin = self.origin.clone();
        if let WindowAccessOrigin::Tuple {
            document_domain, ..
        } = &mut origin
        {
            *document_domain = self.domain.get();
        }
        origin
    }
}

impl WindowSecurityOrigin {
    pub(crate) fn serialized_origin(&self) -> String {
        self.current_origin().serialized_origin()
    }

    pub(crate) fn for_context(context: v8::Local<'_, v8::Context>) -> Option<Self> {
        context
            .get_slot::<WindowContextSecurityOrigin>()
            .map(|origin| Self(WindowSecurityOriginSource::Context(Rc::clone(&origin))))
    }

    pub(super) fn for_popup(origin: Rc<RefCell<PopupWindowSecurityOrigin>>) -> Self {
        Self(WindowSecurityOriginSource::Popup(origin))
    }

    fn current_origin(&self) -> WindowAccessOrigin {
        match &self.0 {
            WindowSecurityOriginSource::Context(origin) => origin.current_origin(),
            WindowSecurityOriginSource::Popup(origin) => origin.borrow().current_origin(),
        }
    }

    pub(crate) fn can_access(&self, target: &Self) -> bool {
        matches!(&self.0, WindowSecurityOriginSource::Context(origin)
            if origin.access_policy == WindowExecutionContextAccessPolicy::Universal)
            || (self.agent_cluster() == target.agent_cluster()
                && self.current_origin().can_access(&target.current_origin()))
    }

    fn agent_cluster(&self) -> Option<AgentClusterIdentity> {
        match &self.0 {
            WindowSecurityOriginSource::Context(origin) => origin.agent_cluster.clone(),
            WindowSecurityOriginSource::Popup(origin) => origin.borrow().agent_cluster.clone(),
        }
    }
}

impl WindowContextSecurityOrigin {
    fn current_origin(&self) -> WindowAccessOrigin {
        let mut origin = self.origin.clone();
        if let WindowAccessOrigin::Tuple {
            document_domain, ..
        } = &mut origin
            && let Some(domain) = &self.domain
        {
            *document_domain = domain.get();
        }
        origin
    }
}

impl PageScriptHost {
    /// Static pure APIs use their concrete function realm, including retained
    /// Document settings, without reading author-visible Window properties.
    pub(crate) fn current_realm_effective_domain(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<String> {
        if let Some(settings) = WindowEnvironmentSettings::for_current_realm(scope) {
            return settings.effective_domain(self);
        }
        let context = scope.get_current_context();
        let identity = self.window_execution_context_identity_for_access_check(context)?;
        if !self.window_execution_context_identity_is_current(identity) {
            return None;
        }
        self.window_access_origin_for_dispatch_scope(identity.dispatch_scope())?
            .effective_domain()
    }

    pub(crate) fn window_origin_key_for_current_realm(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<WindowOriginKey> {
        let context = scope.get_current_context();
        let origin = self
            .window_security_origin_for_context(scope, context)?
            .current_origin();
        match origin {
            WindowAccessOrigin::Tuple {
                serialized_origin, ..
            } => Some(WindowOriginKey::Tuple(serialized_origin)),
            WindowAccessOrigin::Opaque {
                identity: Some(owner),
            } => {
                let namespace = self.ensure_web_storage_opaque_context_nonce();
                let partition = self.browser_context_runtime().storage_partition_identity();
                Some(WindowOriginKey::Opaque {
                    browser_context: partition.browser_context_id().to_owned(),
                    profile_partition: partition.profile_partition_id().to_owned(),
                    namespace,
                    owner,
                })
            }
            WindowAccessOrigin::Opaque { identity: None } => None,
        }
    }

    pub(in crate::native_bridge::context_host) fn main_document_security_origin(&self) -> String {
        self.current_main_document_resource_loader()
            .map(|loader| loader.fetch_context().origin().to_owned())
            .unwrap_or_else(|| moli_url::origin_ascii_serialization(self.document_url()))
    }

    pub(crate) fn window_message_source_security(
        &self,
        dispatch: OwnerDispatchScope,
    ) -> Option<crate::context_bootstrap::RuntimeMessageSourceSecurity> {
        use crate::context_bootstrap::RuntimeMessageSourceSecurity;
        let access = self.window_access_origin_for_dispatch_scope(dispatch)?;
        if let WindowAccessOrigin::Opaque {
            identity: Some(owner),
        } = access
        {
            let inherited = match owner {
                WindowExecutionContextOwner::Frame(window) => self
                    .frame_owner_store
                    .local_windows
                    .get(&window)
                    .and_then(|record| record.inherited_opaque_origin.clone()),
                WindowExecutionContextOwner::LightweightPopup { .. } => None,
            };
            let opaque_origin = inherited.or_else(|| {
                Some(crate::structured_clone::RuntimeMessageOpaqueOrigin::window(
                    self.window_default_context_bootstrap
                        .as_ref()?
                        .resource_owner_id,
                    owner,
                ))
            });
            return Some(RuntimeMessageSourceSecurity::window(
                "null".to_owned(),
                opaque_origin,
            ));
        }
        let security = RuntimeMessageSourceSecurity::window(access.serialized_origin(), None);
        let cross_origin_isolated = self.window_cross_origin_isolated(dispatch);
        if !cross_origin_isolated {
            return Some(security);
        }
        let group = self.window_browsing_context_name(dispatch)?.group();
        Some(security.with_shared_memory_browsing_context_group(group))
    }

    pub(super) fn window_document_domain_state(
        &self,
        owner: OwnerDispatchScope,
    ) -> Option<DocumentDomainState> {
        match owner {
            OwnerDispatchScope::Top => Some(self.document_domain_override.clone()),
            OwnerDispatchScope::Child(handle) => self.child_document_domain_state(handle),
            OwnerDispatchScope::LightweightPopup(id) => {
                self.lightweight_popup_document_domain_state(id)
            }
        }
    }

    pub(crate) fn window_dispatch_scope_for_context<'s>(
        &self,
        _scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
    ) -> Option<OwnerDispatchScope> {
        self.window_execution_context_identity_for_access_check(context)
            .map(|identity| identity.dispatch_scope())
    }

    pub(crate) fn window_security_origin_for_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Context>,
    ) -> Option<WindowSecurityOrigin> {
        if let Some(owner) = crate::script_continuation::running_window(scope, context) {
            return Some(owner.origin);
        }
        WindowSecurityOrigin::for_context(context)
    }

    pub(in crate::native_bridge) fn document_has_same_origin_as_entry<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        document: v8::Local<'s, v8::Object>,
    ) -> bool {
        let document =
            crate::native_bridge::document::document_origin_source_object(scope, document);
        let Ok((host, handle)) =
            crate::native_bridge::node::node_runtime_and_handle_from_object_or_detached(
                scope, document,
            )
        else {
            return false;
        };
        if !std::ptr::eq(host, self) {
            return false;
        }
        let origin = self
            .lightweight_popup_document_origins
            .get(&handle)
            .cloned()
            .or_else(|| {
                let dispatch = if handle == self.document_handle() {
                    OwnerDispatchScope::Top
                } else {
                    OwnerDispatchScope::Child(
                        self.child_browsing_context_host_for_document_handle(handle)?,
                    )
                };
                self.window_access_origin_for_dispatch_scope(dispatch)
            })
            .or_else(|| {
                // Windowless and retained Documents keep their creating realm's
                // origin even after its execution registration has retired.
                let context = document.get_creation_context(scope)?;
                context
                    .get_slot::<WindowContextSecurityOrigin>()
                    .map(|security| security.origin.clone())
            });
        let context = scope.get_entered_or_microtask_context();
        let entry_origin = context
            .get_slot::<WindowContextSecurityOrigin>()
            .map(|security| security.origin.clone());
        origin
            .zip(entry_origin)
            .is_some_and(|(origin, entry)| origin.has_same_origin(&entry))
    }

    pub(crate) fn install_window_context_security_origin(
        &self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        context: v8::Local<'_, v8::Context>,
        dispatch_scope: OwnerDispatchScope,
        access_policy: WindowExecutionContextAccessPolicy,
    ) {
        let Some(origin) = self.window_access_origin_for_dispatch_scope(dispatch_scope) else {
            context.remove_slot::<WindowContextSecurityOrigin>();
            return;
        };
        let domain = match dispatch_scope {
            OwnerDispatchScope::Top => Some(self.document_domain_override.clone()),
            OwnerDispatchScope::Child(handle) => self.child_document_domain_state(handle),
            OwnerDispatchScope::LightweightPopup(id) => {
                self.lightweight_popup_document_domain_state(id)
            }
        };
        if let Some(domain) = &domain {
            domain.register_context(scope, context);
        }
        context.set_slot(Rc::new(WindowContextSecurityOrigin {
            origin,
            domain,
            access_policy,
            agent_cluster: self.window_agent_cluster(dispatch_scope),
        }));
        self.retain_window_global_csp_context(context);
        let scope = &mut v8::ContextScope::new(scope, context);
        crate::context_bootstrap::refresh_global_location_security_origin(scope);
    }

    pub(in crate::native_bridge::context_host) fn window_context_origins_allow_access(
        &self,
        accessing_context: v8::Local<'_, v8::Context>,
        accessed_context: v8::Local<'_, v8::Context>,
    ) -> bool {
        let Some(accessing) = accessing_context.get_slot::<WindowContextSecurityOrigin>() else {
            return false;
        };
        let Some(accessed) = accessed_context.get_slot::<WindowContextSecurityOrigin>() else {
            return false;
        };
        accessing.access_policy == WindowExecutionContextAccessPolicy::Universal
            || (accessing.agent_cluster == accessed.agent_cluster
                && accessing
                    .current_origin()
                    .can_access(&accessed.current_origin()))
    }

    pub(in crate::native_bridge::context_host) fn child_ancestor_origins_referrer_policy_from_owner_attribute(
        &self,
        handle: DomHandle,
    ) -> ChildAncestorOriginsReferrerPolicy {
        match self
            .dom_host()
            .get_attribute(handle, "referrerpolicy")
            .as_deref()
            .and_then(crate::referrer_policy::normalize_referrer_policy)
            .as_deref()
        {
            Some("no-referrer") => ChildAncestorOriginsReferrerPolicy::NoReferrer,
            Some("same-origin") => ChildAncestorOriginsReferrerPolicy::SameOrigin,
            Some(_) | None => ChildAncestorOriginsReferrerPolicy::Default,
        }
    }

    pub(in crate::native_bridge::context_host) fn refresh_current_child_document_ancestor_origins(
        &mut self,
        handle: DomHandle,
    ) {
        let origins = self.capture_child_document_ancestor_origins(handle);
        if let Some(entry) = self.child_browsing_contexts.get_mut(&handle) {
            // Auxiliary Page transfer can temporarily leave the parent outside
            // this host's document registry. Only expose a verified snapshot.
            entry.set_document_internal_ancestor_origins(origins.unwrap_or_default());
        }
    }

    fn capture_child_document_ancestor_origins(
        &self,
        handle: DomHandle,
    ) -> Option<Vec<WindowAccessOrigin>> {
        let child_origin = self.child_window_access_origin(handle)?;
        let parent_scope = self.owner_dispatch_scope_for_node(handle)?;
        let parent_origin = self.window_access_origin_for_dispatch_scope(parent_scope)?;
        let parent_ancestor_origins = match parent_scope {
            OwnerDispatchScope::Child(parent) => self
                .child_browsing_contexts
                .get(&parent)
                .map(ChildBrowsingContextEntry::document_internal_ancestor_origins)
                .unwrap_or_default(),
            OwnerDispatchScope::Top | OwnerDispatchScope::LightweightPopup(_) => Vec::new(),
        };
        let policy = self
            .child_browsing_contexts
            .get(&handle)?
            .ancestor_origins_referrer_policy_snapshot();
        Some(build_child_document_internal_ancestor_origins(
            parent_origin,
            &parent_ancestor_origins,
            &child_origin,
            policy,
        ))
    }

    pub(crate) fn child_browsing_context_ancestor_origins(
        &self,
        handle: DomHandle,
    ) -> Option<Vec<String>> {
        self.current_child_document_task_owner(handle)?;
        Some(
            self.child_browsing_contexts
                .get(&handle)?
                .document_internal_ancestor_origins()
                .into_iter()
                .map(|origin| origin.serialized_origin())
                .collect(),
        )
    }

    pub(crate) fn main_default_world_security_token_key(&self) -> Option<String> {
        if self.document_sandbox_policy().forces_opaque_origin {
            return None;
        }
        let origin = self.main_document_origin();
        if self.document_domain_override.get().is_some() {
            return None;
        }
        self.window_default_world_token_for_agent_cluster(OwnerDispatchScope::Top, origin)
    }

    pub(crate) fn popup_default_world_security_token_key(&self, popup_id: u64) -> Option<String> {
        let origin = self.lightweight_popup_access_origin(popup_id)?;
        if self
            .lightweight_popup_document_domain_state(popup_id)?
            .get()
            .is_some()
        {
            return None;
        }
        self.window_default_world_token_for_agent_cluster(
            OwnerDispatchScope::LightweightPopup(popup_id),
            origin.serialized_origin(),
        )
    }

    pub(crate) fn child_default_world_security_token_key(
        &self,
        handle: DomHandle,
    ) -> Option<String> {
        if self.child_browsing_context_has_opaque_origin(handle) {
            return None;
        }
        let origin = self.child_browsing_context_window_origin(handle)?;
        if self
            .child_effective_origin_document_domain_override(handle)?
            .is_some()
        {
            return None;
        }
        self.window_default_world_token_for_agent_cluster(OwnerDispatchScope::Child(handle), origin)
    }

    fn window_default_world_token_for_agent_cluster(
        &self,
        owner: OwnerDispatchScope,
        origin: String,
    ) -> Option<String> {
        match self.window_agent_cluster(owner) {
            Some(cluster) => {
                cluster.window_security_token_key(WINDOW_CLUSTER_SECURITY_TOKEN_PREFIX)
            }
            None => window_security_token_key(origin),
        }
    }

    pub(crate) fn install_child_default_world_security_token(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
        context: v8::Local<'_, v8::Context>,
    ) -> bool {
        let key = self.child_default_world_security_token_key(handle);
        // An inherited opaque origin has no serialized token key. Keep the
        // parent's actual token so related Pages recognize the same origin
        // without comparing host-local opaque owner identifiers.
        if key.is_none()
            && self.child_browsing_context_inherits_parent_origin(handle)
            && self
                .child_window_access_origin(handle)
                .is_some_and(|origin| matches!(origin, WindowAccessOrigin::Opaque { .. }))
            && let Some(parent) = self.owner_dispatch_scope_for_node(handle)
            && self.window_scopes_have_same_origin(parent, OwnerDispatchScope::Child(handle))
            && let Some(owner) = self.current_window_execution_context_owner(parent)
            && let Some((_, parent)) = self.window_execution_context(scope, owner, parent)
        {
            context.set_security_token(parent.get_security_token(scope));
            return true;
        }
        set_window_security_token(scope, context, key.as_deref())
    }

    pub(crate) fn main_isolated_world_security_token_key(&self) -> Option<String> {
        if self.document_sandbox_policy().forces_opaque_origin {
            return None;
        }
        self.window_isolated_world_token_for_agent_cluster(
            OwnerDispatchScope::Top,
            self.main_document_origin(),
            self.document_domain_override.get().is_some(),
        )
    }

    pub(crate) fn child_isolated_world_security_token_key(
        &self,
        handle: DomHandle,
    ) -> Option<String> {
        if self.child_browsing_context_has_opaque_origin(handle) {
            return None;
        }
        let origin = self.child_browsing_context_window_origin(handle)?;
        self.window_isolated_world_token_for_agent_cluster(
            OwnerDispatchScope::Child(handle),
            origin,
            self.child_browsing_context_document_domain_override(handle)
                .is_some(),
        )
    }

    fn window_isolated_world_token_for_agent_cluster(
        &self,
        owner: OwnerDispatchScope,
        origin: String,
        document_domain_was_set: bool,
    ) -> Option<String> {
        let origin_key = window_isolated_world_security_token_key(origin, document_domain_was_set)?;
        match self.window_agent_cluster(owner) {
            Some(cluster) => {
                cluster.window_security_token_key(WINDOW_ISOLATED_CLUSTER_SECURITY_TOKEN_PREFIX)
            }
            None => Some(origin_key),
        }
    }

    pub(crate) fn refresh_security_tokens_after_document_domain_mutation(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        document_handle: DomHandle,
    ) -> usize {
        let target_child = self.child_browsing_context_handle_for_stored_document(document_handle);
        let target_is_main = document_handle == self.document_handle();
        let target_popup = self.lightweight_popup_id_for_document_handle(document_handle);
        if !target_is_main && target_child.is_none() && target_popup.is_none() {
            return 0;
        }

        let domain = if target_is_main {
            Some(self.document_domain_override.clone())
        } else {
            target_child
                .and_then(|handle| self.child_document_domain_state(handle))
                .or_else(|| {
                    target_popup.and_then(|id| self.lightweight_popup_document_domain_state(id))
                })
        };
        if let Some(domain) = domain {
            domain.invalidate_context_tokens(scope);
        }

        let mut dispatch_scopes = vec![OwnerDispatchScope::Top];
        dispatch_scopes.extend(
            self.child_browsing_context_handles_in_document_order()
                .into_iter()
                .map(OwnerDispatchScope::Child),
        );

        let mut updated = 0;
        for dispatch_scope in dispatch_scopes {
            let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
                continue;
            };
            let Some((_, context)) = self.window_execution_context(scope, owner, dispatch_scope)
            else {
                continue;
            };
            let key = match dispatch_scope {
                OwnerDispatchScope::Top => self.main_default_world_security_token_key(),
                OwnerDispatchScope::Child(handle) => {
                    self.child_default_world_security_token_key(handle)
                }
                OwnerDispatchScope::LightweightPopup(_) => None,
            };
            if set_window_security_token(scope, context, key.as_deref()) {
                updated += 1;
            }
        }
        updated += self.refresh_isolated_window_security_tokens(scope);
        self.refresh_child_window_access_surfaces_after_origin_mutation(scope);
        if let Some(environment) = self.page_script_environment() {
            for related in environment.related_document_hosts() {
                let related_ptr = related.as_ptr();
                if std::ptr::eq(related_ptr, self) {
                    continue;
                }
                let related_host = unsafe { &*related_ptr };
                if !std::rc::Rc::ptr_eq(
                    &self.document_domain_override.0,
                    &related_host.document_domain_override.0,
                ) {
                    continue;
                }
                let dispatch_scope = OwnerDispatchScope::Top;
                let Some(owner) =
                    related_host.current_window_execution_context_owner(dispatch_scope)
                else {
                    continue;
                };
                if let Some((_, context)) =
                    related_host.window_execution_context(scope, owner, dispatch_scope)
                    && set_window_security_token(
                        scope,
                        context,
                        related_host
                            .main_default_world_security_token_key()
                            .as_deref(),
                    )
                {
                    updated += 1;
                }
                updated += related_host.refresh_isolated_window_security_tokens(scope);
            }
        }
        updated
    }

    fn refresh_isolated_window_security_tokens(&self, scope: &mut v8::PinScope<'_, '_>) -> usize {
        // Clone only weak handles before entering V8. Neither the membership
        // store's borrow nor a strong Context root survives this refresh.
        let contexts = self.isolated_window_contexts_for_security_refresh();
        let mut updated = 0;
        for (token, weak) in contexts {
            let Some(context) = weak.to_local(scope) else {
                continue;
            };
            if !crate::util::context_host_ptr_from_context_slot(context)
                .is_some_and(|host| std::ptr::eq(host, self))
            {
                continue;
            }
            let Some(identity) = self.window_execution_context_identity_for_access_check(context)
            else {
                continue;
            };
            if identity.realm_token() != token
                || !self.window_execution_context_identity_is_current(identity)
            {
                continue;
            }
            let key = match identity.dispatch_scope() {
                OwnerDispatchScope::Top => self.main_isolated_world_security_token_key(),
                OwnerDispatchScope::Child(handle) => {
                    self.child_isolated_world_security_token_key(handle)
                }
                OwnerDispatchScope::LightweightPopup(_) => continue,
            };
            if set_window_security_token(scope, context, key.as_deref()) {
                updated += 1;
            }
        }
        updated
    }

    pub(crate) fn refresh_child_default_world_security_token(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) -> bool {
        let dispatch_scope = OwnerDispatchScope::Child(handle);
        let Some(owner) = self.current_window_execution_context_owner(dispatch_scope) else {
            return false;
        };
        let Some((_, context)) = self.window_execution_context(scope, owner, dispatch_scope) else {
            return false;
        };
        self.install_window_context_security_origin(
            scope,
            context,
            dispatch_scope,
            WindowExecutionContextAccessPolicy::EnforceWebOrigin,
        );
        self.install_child_default_world_security_token(scope, handle, context)
    }

    pub(crate) fn refresh_main_default_world_security_origin(
        &self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        context: v8::Local<'_, v8::Context>,
    ) -> bool {
        self.install_window_context_security_origin(
            scope,
            context,
            OwnerDispatchScope::Top,
            WindowExecutionContextAccessPolicy::EnforceWebOrigin,
        );
        set_window_security_token(
            scope,
            context,
            self.main_default_world_security_token_key().as_deref(),
        )
    }

    fn child_effective_origin_document_domain_override(
        &self,
        handle: DomHandle,
    ) -> Option<Option<String>> {
        self.child_browsing_contexts.get(&handle)?;
        Some(self.child_browsing_context_document_domain_override(handle))
    }

    pub(in crate::native_bridge::context_host) fn top_window_can_access_child(
        &self,
        handle: DomHandle,
    ) -> bool {
        let Some(top) = self.main_window_access_origin() else {
            return false;
        };
        let Some(child) = self.child_window_access_origin(handle) else {
            return false;
        };
        self.window_agent_clusters_match(
            OwnerDispatchScope::Top,
            self,
            OwnerDispatchScope::Child(handle),
        ) && top.can_access(&child)
    }

    pub(crate) fn frame_owner_can_access_content_document(&self, handle: DomHandle) -> bool {
        let Some(document) = self.dom_host().owner_document_handle(handle) else {
            return false;
        };
        let owner_scope = if document == self.document_handle() {
            OwnerDispatchScope::Top
        } else if let Some(parent) =
            self.child_browsing_context_handle_for_stored_document(document)
        {
            OwnerDispatchScope::Child(parent)
        } else if let Some(popup) = self.lightweight_popup_id_for_document_handle(document) {
            OwnerDispatchScope::LightweightPopup(popup)
        } else {
            return false;
        };
        // The returned Document also passes the native Window agent-cluster
        // check. The container's node Document owns this access, independently
        // from the callback's realm or the top-level Window.
        self.window_agent_clusters_match(owner_scope, self, OwnerDispatchScope::Child(handle))
            && self
                .window_access_origin_for_dispatch_scope(owner_scope)
                .zip(self.child_window_access_origin(handle))
                .is_some_and(|(owner, child)| owner.can_access(&child))
    }

    pub(in crate::native_bridge::context_host) fn accessing_context_can_access_child_window(
        &self,
        context: v8::Local<'_, v8::Context>,
        handle: DomHandle,
    ) -> bool {
        let Some(host_ptr) = crate::util::context_host_ptr_from_context_slot(context) else {
            return false;
        };
        let accessing_host = unsafe { &*host_ptr };
        let Some(identity) = accessing_host
            .window_execution_context_identity_for_access_check(context)
            .filter(|identity| {
                accessing_host.window_execution_context_identity_is_current(*identity)
            })
        else {
            return false;
        };
        let target = OwnerDispatchScope::Child(handle);
        if std::ptr::eq(accessing_host, self) {
            return self.window_execution_context_can_access_dispatch_scope(identity, target);
        }
        if identity.grants_universal_access() {
            return true;
        }
        // Opaque identities are host-local; only tuple origins can be compared
        // between hosts before the target has materialized a V8 Context.
        accessing_host.window_agent_clusters_match(identity.dispatch_scope(), self, target)
            && accessing_host
                .window_access_origin(identity)
                .zip(self.child_window_access_origin(handle))
                .is_some_and(|(origin, target)| {
                    matches!(
                        (&origin, &target),
                        (
                            WindowAccessOrigin::Tuple { .. },
                            WindowAccessOrigin::Tuple { .. }
                        )
                    ) && origin.can_access(&target)
                })
    }

    /// Compares the Window's origin with its top-level origin without applying
    /// `document.domain` relaxation. Algorithms that require "same origin"
    /// use this rather than the broader Window access check.
    pub(crate) fn child_window_has_same_origin_with_its_top_level_origin(
        &self,
        handle: DomHandle,
    ) -> bool {
        let top = match self.child_window_top_level_popup_id(handle) {
            Some(popup_id) => self.lightweight_popup_window_access_origin(popup_id),
            None => self.main_window_access_origin(),
        };
        let Some(top) = top else {
            return false;
        };
        let Some(child) = self.child_window_access_origin(handle) else {
            return false;
        };
        top.is_same_origin(&child)
    }

    pub(super) fn child_window_top_level_popup_id(&self, mut handle: DomHandle) -> Option<u64> {
        for _ in 0..=self.child_browsing_contexts.len() {
            let Some(parent) = self.child_browsing_context_parent_handle(handle) else {
                break;
            };
            handle = parent;
        }
        self.child_browsing_context_popup_owner_id(handle)
    }

    pub(in crate::native_bridge::context_host) fn child_window_can_access_lightweight_popup(
        &self,
        handle: DomHandle,
        popup_id: u64,
    ) -> bool {
        let Some(child) = self.child_window_access_origin(handle) else {
            return false;
        };
        let Some(popup) = self.lightweight_popup_window_access_origin(popup_id) else {
            return false;
        };
        child.can_access(&popup)
    }

    pub(crate) fn window_execution_context_can_access(
        &self,
        accessing: WindowExecutionContextIdentity,
        accessed: WindowExecutionContextIdentity,
    ) -> bool {
        if !self.window_execution_context_identity_is_current(accessed) {
            return false;
        }
        self.window_execution_context_can_access_dispatch_scope(
            accessing,
            accessed.dispatch_scope(),
        )
    }

    pub(crate) fn window_execution_context_can_access_other_host(
        &self,
        accessing: WindowExecutionContextIdentity,
        target_host: &PageScriptHost,
        accessed: WindowExecutionContextIdentity,
    ) -> bool {
        if !self.window_execution_context_identity_is_current(accessing)
            || !target_host.window_execution_context_identity_is_current(accessed)
        {
            return false;
        }
        if accessing.grants_universal_access() {
            return true;
        }
        if !self.window_agent_clusters_match(
            accessing.dispatch_scope(),
            target_host,
            accessed.dispatch_scope(),
        ) {
            return false;
        }
        let Some(origin) = self.window_access_origin(accessing) else {
            return false;
        };
        let Some(target) =
            target_host.window_access_origin_for_dispatch_scope(accessed.dispatch_scope())
        else {
            return false;
        };
        // Opaque owner identifiers are local to each host. Shared opaque
        // origins are authorized by their V8 security token before this path.
        matches!(
            (&origin, &target),
            (
                WindowAccessOrigin::Tuple { .. },
                WindowAccessOrigin::Tuple { .. }
            )
        ) && origin.can_access(&target)
    }

    /// Checks Window access before the target realm is entered or materialized.
    ///
    /// WebIDL operations such as a borrowed `fetch()` must authorize the
    /// receiver while still in the accessing realm. Resolving only the target
    /// V8 context first would let cross-origin callers bypass the WindowProxy
    /// boundary by entering that context directly.
    pub(crate) fn window_execution_context_can_access_dispatch_scope(
        &self,
        accessing: WindowExecutionContextIdentity,
        accessed_scope: OwnerDispatchScope,
    ) -> bool {
        if !self.window_execution_context_identity_is_current(accessing) {
            return false;
        }
        let Some(accessed_owner) = self.current_window_execution_context_owner(accessed_scope)
        else {
            return false;
        };
        if accessing.grants_universal_access() {
            return true;
        }
        if accessing.owner() == accessed_owner {
            return true;
        }
        if !self.window_agent_clusters_match(accessing.dispatch_scope(), self, accessed_scope) {
            return false;
        }
        let Some(accessing_origin) = self.window_access_origin(accessing) else {
            return false;
        };
        let Some(accessed_origin) = self.window_access_origin_for_dispatch_scope(accessed_scope)
        else {
            return false;
        };
        accessing_origin.can_access(&accessed_origin)
    }

    fn window_agent_clusters_match(
        &self,
        source: OwnerDispatchScope,
        target_host: &Self,
        target: OwnerDispatchScope,
    ) -> bool {
        self.window_agent_cluster(source) == target_host.window_agent_cluster(target)
    }

    fn window_access_origin(
        &self,
        identity: WindowExecutionContextIdentity,
    ) -> Option<WindowAccessOrigin> {
        match (identity.owner(), identity.dispatch_scope()) {
            (WindowExecutionContextOwner::Frame(_), OwnerDispatchScope::Top) => {
                self.main_window_access_origin()
            }
            (WindowExecutionContextOwner::Frame(_), OwnerDispatchScope::Child(child_handle)) => {
                self.child_window_access_origin(child_handle)
            }
            (
                WindowExecutionContextOwner::LightweightPopup { popup_id, .. },
                OwnerDispatchScope::LightweightPopup(dispatch_popup_id),
            ) if popup_id == dispatch_popup_id => {
                self.lightweight_popup_window_access_origin(popup_id)
            }
            _ => None,
        }
    }

    fn lightweight_popup_window_access_origin(&self, popup_id: u64) -> Option<WindowAccessOrigin> {
        self.lightweight_popup_access_origin(popup_id)
    }

    /// Read native context state, including inherited and sandboxed empty
    /// documents. A mutable API base URL never changes this security state.
    pub(crate) fn window_is_secure_context(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        mut owner: OwnerDispatchScope,
    ) -> Option<bool> {
        for _ in 0..=self.child_browsing_contexts.len() {
            match owner {
                OwnerDispatchScope::Top => {
                    let context = self.page_default_context(scope)?;
                    let scope = &mut v8::ContextScope::new(scope, context);
                    let global = context.global(scope);
                    return Some(
                        crate::context_bootstrap::window_realm_secure_context_available(
                            scope, global,
                        ),
                    );
                }
                OwnerDispatchScope::Child(handle) => {
                    let entry = self.child_browsing_contexts.get(&handle)?;
                    if !entry.security_origin_inherited() {
                        return entry
                            .current_document_url()
                            .map(|url| moli_url::is_potentially_trustworthy_url(&url));
                    }
                    // Empty Documents inherit within their actual frame tree.
                    // A popup is its root; the opener is not an ancestor.
                    owner = self.owner_dispatch_scope_for_node(handle)?;
                }
                OwnerDispatchScope::LightweightPopup(popup_id) => {
                    return self.lightweight_popup_secure_context(popup_id);
                }
            }
        }
        None
    }

    pub(crate) fn window_document_origin(&self, scope: OwnerDispatchScope) -> Option<String> {
        self.window_access_origin_for_dispatch_scope(scope)
            .map(|origin| origin.serialized_origin())
    }

    pub(crate) fn window_scopes_have_same_origin(
        &self,
        source: OwnerDispatchScope,
        target: OwnerDispatchScope,
    ) -> bool {
        self.window_access_origin_for_dispatch_scope(source)
            .zip(self.window_access_origin_for_dispatch_scope(target))
            .is_some_and(|(source, target)| source.has_same_origin(&target))
    }

    pub(crate) fn window_scopes_have_same_origin_domain(
        &self,
        source: OwnerDispatchScope,
        target: OwnerDispatchScope,
    ) -> bool {
        self.window_access_origin_for_dispatch_scope(source)
            .zip(self.window_access_origin_for_dispatch_scope(target))
            .is_some_and(|(source, target)| source.can_access(&target))
    }

    pub(crate) fn main_document_origin(&self) -> String {
        self.main_window_access_origin()
            .map(|origin| origin.serialized_origin())
            .unwrap_or_else(|| "null".to_owned())
    }

    pub(crate) fn main_document_secure_context_url(&self) -> url::Url {
        url::Url::parse(&self.main_document_origin())
            .unwrap_or_else(|_| self.document_url().clone())
    }

    pub(in crate::native_bridge::context_host) fn window_access_origin_for_dispatch_scope(
        &self,
        dispatch_scope: OwnerDispatchScope,
    ) -> Option<WindowAccessOrigin> {
        match dispatch_scope {
            OwnerDispatchScope::Top => self.main_window_access_origin(),
            OwnerDispatchScope::Child(handle) => self.child_window_access_origin(handle),
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                self.lightweight_popup_window_access_origin(popup_id)
            }
        }
    }

    pub(in crate::native_bridge::context_host) fn main_window_access_origin(
        &self,
    ) -> Option<WindowAccessOrigin> {
        if !self
            .document_policy_container()
            .sandbox
            .forces_opaque_origin
            && let Some(state) = &self.about_document_state
        {
            let mut origin = state.origin().clone();
            if let WindowAccessOrigin::Tuple {
                document_domain, ..
            } = &mut origin
            {
                *document_domain = self.document_domain_override.get();
            }
            return Some(origin);
        }
        let serialized_origin = self.main_document_security_origin();
        if self.document_sandbox_policy().forces_opaque_origin || serialized_origin == "null" {
            return Some(WindowAccessOrigin::opaque(
                self.current_window_execution_context_owner(OwnerDispatchScope::Top)?,
            ));
        }
        WindowAccessOrigin::from_serialized_origin(
            serialized_origin,
            self.document_domain_override.get(),
        )
    }

    pub(in crate::native_bridge::context_host) fn child_window_access_origin(
        &self,
        handle: DomHandle,
    ) -> Option<WindowAccessOrigin> {
        let serialized_origin = self.child_browsing_context_window_origin(handle)?;
        self.child_window_access_origin_with_serialized_origin(
            handle,
            serialized_origin,
            self.child_effective_origin_document_domain_override(handle)?,
            self.current_window_execution_context_owner(OwnerDispatchScope::Child(handle)),
        )
    }

    pub(in crate::native_bridge::context_host) fn prospective_child_window_access_origin(
        &self,
        handle: DomHandle,
        serialized_origin: &str,
    ) -> Option<WindowAccessOrigin> {
        // A new tuple origin has not set document.domain. A newly created
        // opaque origin has a fresh nonce and therefore no identity in common
        // with the current LocalWindow; inherited opaque origins are resolved
        // to their creator below.
        self.child_window_access_origin_with_serialized_origin(
            handle,
            serialized_origin.to_owned(),
            None,
            None,
        )
    }

    fn child_window_access_origin_with_serialized_origin(
        &self,
        handle: DomHandle,
        serialized_origin: String,
        document_domain: Option<String>,
        own_opaque_identity: Option<WindowExecutionContextOwner>,
    ) -> Option<WindowAccessOrigin> {
        let entry = self.child_browsing_contexts.get(&handle)?;
        if serialized_origin != "null" {
            return WindowAccessOrigin::from_serialized_origin(serialized_origin, document_domain);
        }
        if entry.security_origin_inherited() && !entry.document_sandbox_forces_opaque_origin() {
            if let Some(origin) = entry.current_local_history_origin() {
                return Some(origin.clone());
            }
            if let Some(popup_id) = self.child_browsing_context_popup_owner_id(handle) {
                return self.lightweight_popup_window_access_origin(popup_id);
            }
            return self
                .child_browsing_context_parent_handle(handle)
                .map_or_else(
                    || self.main_window_access_origin(),
                    |parent| self.child_window_access_origin(parent),
                );
        }
        Some(WindowAccessOrigin::Opaque {
            identity: own_opaque_identity,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum WindowAccessOrigin {
    Opaque {
        identity: Option<WindowExecutionContextOwner>,
    },
    Tuple {
        serialized_origin: String,
        scheme: String,
        document_domain: Option<String>,
    },
}

impl WindowAccessOrigin {
    pub(in crate::native_bridge::context_host) fn effective_domain(&self) -> Option<String> {
        match self {
            Self::Opaque { .. } => None,
            Self::Tuple {
                serialized_origin,
                document_domain,
                ..
            } => document_domain.clone().or_else(|| {
                url::Url::parse(serialized_origin)
                    .ok()?
                    .host_str()
                    .map(str::to_owned)
            }),
        }
    }

    /// Compare document origins without document.domain relaxation.
    pub(in crate::native_bridge::context_host) fn is_same_origin(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Tuple {
                    serialized_origin: left,
                    ..
                },
                Self::Tuple {
                    serialized_origin: right,
                    ..
                },
            ) => left == right,
            (
                Self::Opaque {
                    identity: Some(left),
                },
                Self::Opaque {
                    identity: Some(right),
                },
            ) => left == right,
            _ => false,
        }
    }

    pub(in crate::native_bridge::context_host) fn opaque(
        identity: WindowExecutionContextOwner,
    ) -> Self {
        Self::Opaque {
            identity: Some(identity),
        }
    }

    fn opaque_without_identity() -> Self {
        Self::Opaque { identity: None }
    }

    pub(in crate::native_bridge::context_host) fn from_serialized_origin(
        serialized_origin: String,
        document_domain: Option<String>,
    ) -> Option<Self> {
        if serialized_origin == "null" {
            return Some(Self::Opaque { identity: None });
        }
        let scheme = url::Url::parse(&serialized_origin)
            .ok()?
            .scheme()
            .to_owned();
        Some(Self::Tuple {
            serialized_origin,
            scheme,
            document_domain,
        })
    }

    pub(in crate::native_bridge::context_host) fn can_access(&self, target: &Self) -> bool {
        if let (
            Self::Opaque {
                identity: Some(accessing_identity),
            },
            Self::Opaque {
                identity: Some(target_identity),
            },
        ) = (self, target)
        {
            return accessing_identity == target_identity;
        }
        let (
            Self::Tuple {
                serialized_origin: accessing_origin,
                scheme: accessing_scheme,
                document_domain: accessing_domain,
            },
            Self::Tuple {
                serialized_origin: target_origin,
                scheme: target_scheme,
                document_domain: target_domain,
            },
        ) = (self, target)
        else {
            return false;
        };
        match (accessing_domain, target_domain) {
            (None, None) => accessing_origin == target_origin,
            (Some(accessing_domain), Some(target_domain)) => {
                accessing_scheme == target_scheme && accessing_domain == target_domain
            }
            _ => false,
        }
    }

    pub(in crate::native_bridge::context_host) fn has_same_origin(&self, target: &Self) -> bool {
        match (self, target) {
            (
                Self::Opaque {
                    identity: Some(origin),
                },
                Self::Opaque {
                    identity: Some(target_origin),
                },
            ) => origin == target_origin,
            (
                Self::Tuple {
                    serialized_origin: origin,
                    ..
                },
                Self::Tuple {
                    serialized_origin: target_origin,
                    ..
                },
            ) => origin == target_origin,
            _ => false,
        }
    }

    pub(crate) fn serialized_origin(&self) -> String {
        match self {
            Self::Opaque { .. } => "null".to_owned(),
            Self::Tuple {
                serialized_origin, ..
            } => serialized_origin.clone(),
        }
    }
}

fn build_child_document_internal_ancestor_origins(
    parent_origin: WindowAccessOrigin,
    parent_ancestor_origins: &[WindowAccessOrigin],
    child_origin: &WindowAccessOrigin,
    policy: ChildAncestorOriginsReferrerPolicy,
) -> Vec<WindowAccessOrigin> {
    let mut masked = match policy {
        ChildAncestorOriginsReferrerPolicy::NoReferrer => true,
        ChildAncestorOriginsReferrerPolicy::SameOrigin => {
            !parent_origin.is_same_origin(child_origin)
        }
        ChildAncestorOriginsReferrerPolicy::Default => false,
    };
    let mut origins = Vec::with_capacity(1 + parent_ancestor_origins.len());
    origins.push(if masked {
        WindowAccessOrigin::opaque_without_identity()
    } else {
        parent_origin.clone()
    });
    for ancestor_origin in parent_ancestor_origins {
        if masked && ancestor_origin.is_same_origin(&parent_origin) {
            origins.push(WindowAccessOrigin::opaque_without_identity());
        } else {
            masked = false;
            origins.push(ancestor_origin.clone());
        }
    }
    origins
}

pub(crate) fn set_window_security_token(
    scope: &mut v8::PinScope<'_, '_, ()>,
    context: v8::Local<'_, v8::Context>,
    key: Option<&str>,
) -> bool {
    let Some(key) = key else {
        context.use_default_security_token();
        return true;
    };
    let Some(token) =
        v8::String::new_from_utf8(scope, key.as_bytes(), v8::NewStringType::Internalized)
    else {
        context.use_default_security_token();
        return false;
    };
    context.set_security_token(token.into());
    true
}

fn window_security_token_key(origin: String) -> Option<String> {
    (origin != "null").then(|| format!("{WINDOW_SECURITY_TOKEN_PREFIX}{origin}"))
}

fn window_isolated_world_security_token_key(
    frame_origin: String,
    frame_document_domain_was_set: bool,
) -> Option<String> {
    if frame_document_domain_was_set || frame_origin == "null" {
        return None;
    }
    // Blink concatenates the frame origin token with an isolated copy of that
    // origin. Keep the same separation from the default world while allowing
    // the isolated context to access its own WindowProxy.
    Some(format!(
        "{WINDOW_ISOLATED_WORLD_SECURITY_TOKEN_PREFIX}{frame_origin}|{frame_origin}"
    ))
}

#[cfg(test)]
mod tests {
    use super::{
        ChildAncestorOriginsReferrerPolicy, WindowAccessOrigin,
        build_child_document_internal_ancestor_origins, window_isolated_world_security_token_key,
        window_security_token_key,
    };
    use crate::{frame_owner_model::LocalWindowId, native_bridge::WindowExecutionContextOwner};

    #[test]
    fn opaque_origin_does_not_receive_a_shared_security_token() {
        assert_eq!(window_security_token_key("null".to_owned()), None);
    }

    #[test]
    fn opaque_origin_access_requires_the_same_non_serialized_identity() {
        let inherited_identity = WindowExecutionContextOwner::Frame(LocalWindowId(7));
        let distinct_identity = WindowExecutionContextOwner::Frame(LocalWindowId(8));
        let inherited = WindowAccessOrigin::opaque(inherited_identity);

        assert!(inherited.can_access(&WindowAccessOrigin::opaque(inherited_identity)));
        assert!(!inherited.can_access(&WindowAccessOrigin::opaque(distinct_identity)));
        assert!(!inherited.can_access(&WindowAccessOrigin::Opaque { identity: None }));
        assert!(inherited.has_same_origin(&WindowAccessOrigin::opaque(inherited_identity)));
        assert!(!inherited.has_same_origin(&WindowAccessOrigin::opaque(distinct_identity)));
        assert!(!inherited.has_same_origin(&WindowAccessOrigin::Opaque { identity: None }));
    }

    #[test]
    fn same_origin_compares_tuples_without_document_domain_relaxation() {
        let origin = |url: &str, domain: Option<&str>| {
            WindowAccessOrigin::from_serialized_origin(url.to_owned(), domain.map(str::to_owned))
                .unwrap()
        };
        let parent = origin("https://a.example.test:8443", Some("example.test"));
        let same = origin("https://a.example.test:8443", None);
        let relaxed = origin("https://b.example.test:9443", Some("example.test"));
        assert!(parent.has_same_origin(&same));
        assert!(parent.can_access(&relaxed));
        assert!(!parent.has_same_origin(&relaxed));
        assert!(!parent.has_same_origin(&origin("http://a.example.test:8443", None)));
        assert!(!parent.has_same_origin(&origin("https://a.example.test:9443", None)));
    }

    #[test]
    fn tuple_origin_receives_a_stable_namespaced_security_token() {
        assert_eq!(
            window_security_token_key("https://example.test".to_owned()).as_deref(),
            Some("moli-window-origin-v1:https://example.test")
        );
    }

    #[test]
    fn document_domain_access_requires_both_documents_and_ignores_port() {
        let accessing = WindowAccessOrigin::from_serialized_origin(
            "https://www.example.test:8443".to_owned(),
            Some("example.test".to_owned()),
        )
        .expect("accessing origin");
        let target = WindowAccessOrigin::from_serialized_origin(
            "https://sub.example.test:9443".to_owned(),
            Some("example.test".to_owned()),
        )
        .expect("target origin");
        let target_without_domain = WindowAccessOrigin::from_serialized_origin(
            "https://sub.example.test:9443".to_owned(),
            None,
        )
        .expect("target origin without domain");

        assert!(accessing.can_access(&target));
        assert!(!accessing.can_access(&target_without_domain));
    }

    #[test]
    fn same_origin_check_does_not_use_document_domain_relaxation() {
        let original = WindowAccessOrigin::from_serialized_origin(
            "https://www.example.test:8443".to_owned(),
            None,
        )
        .expect("original origin");
        let original_with_domain = WindowAccessOrigin::from_serialized_origin(
            "https://www.example.test:8443".to_owned(),
            Some("example.test".to_owned()),
        )
        .expect("original origin with document.domain");
        let relaxed_peer = WindowAccessOrigin::from_serialized_origin(
            "https://sub.example.test:9443".to_owned(),
            Some("example.test".to_owned()),
        )
        .expect("relaxed peer origin");

        assert!(original.is_same_origin(&original_with_domain));
        assert!(!original_with_domain.is_same_origin(&relaxed_peer));
        assert!(original_with_domain.can_access(&relaxed_peer));
    }

    #[test]
    fn effective_domain_uses_the_origins_domain_without_changing_its_serialization() {
        let original = WindowAccessOrigin::from_serialized_origin(
            "https://www.example.test:8443".to_owned(),
            None,
        )
        .expect("tuple origin");
        assert_eq!(
            original.effective_domain().as_deref(),
            Some("www.example.test")
        );
        let relaxed = WindowAccessOrigin::from_serialized_origin(
            original.serialized_origin(),
            Some("example.test".to_owned()),
        )
        .expect("relaxed tuple origin");
        assert_eq!(relaxed.effective_domain().as_deref(), Some("example.test"));
        assert_eq!(relaxed.serialized_origin(), original.serialized_origin());
        assert_eq!(
            WindowAccessOrigin::opaque_without_identity().effective_domain(),
            None
        );
        let ipv6 =
            WindowAccessOrigin::from_serialized_origin("https://[::1]:8443".to_owned(), None)
                .expect("IP origin");
        assert_eq!(ipv6.effective_domain().as_deref(), Some("[::1]"));
    }

    #[test]
    fn ancestor_origins_mask_the_same_origin_parent_prefix_only() {
        let origin_a =
            WindowAccessOrigin::from_serialized_origin("https://a.example.test".to_owned(), None)
                .expect("origin A");
        let origin_b =
            WindowAccessOrigin::from_serialized_origin("https://b.example.test".to_owned(), None)
                .expect("origin B");

        let no_referrer = build_child_document_internal_ancestor_origins(
            origin_b.clone(),
            &[origin_b.clone(), origin_a.clone()],
            &origin_a,
            ChildAncestorOriginsReferrerPolicy::NoReferrer,
        );
        assert_eq!(
            no_referrer
                .iter()
                .map(WindowAccessOrigin::serialized_origin)
                .collect::<Vec<_>>(),
            vec!["null", "null", "https://a.example.test"]
        );

        let same_origin = build_child_document_internal_ancestor_origins(
            origin_b.clone(),
            std::slice::from_ref(&origin_a),
            &origin_a,
            ChildAncestorOriginsReferrerPolicy::SameOrigin,
        );
        assert_eq!(
            same_origin
                .iter()
                .map(WindowAccessOrigin::serialized_origin)
                .collect::<Vec<_>>(),
            vec!["null", "https://a.example.test"]
        );

        let default = build_child_document_internal_ancestor_origins(
            origin_b,
            &[origin_a],
            &WindowAccessOrigin::from_serialized_origin(
                "https://child.example.test".to_owned(),
                None,
            )
            .expect("child origin"),
            ChildAncestorOriginsReferrerPolicy::Default,
        );
        assert_eq!(
            default
                .iter()
                .map(WindowAccessOrigin::serialized_origin)
                .collect::<Vec<_>>(),
            vec!["https://b.example.test", "https://a.example.test"]
        );
    }

    #[test]
    fn isolated_world_uses_a_distinct_composite_origin_token() {
        let origin = "https://example.test".to_owned();
        let isolated = window_isolated_world_security_token_key(origin.clone(), false);

        assert_eq!(
            isolated.as_deref(),
            Some("moli-window-isolated-origin-v1:https://example.test|https://example.test")
        );
        assert_ne!(isolated, window_security_token_key(origin));
    }

    #[test]
    fn isolated_world_uses_full_access_check_for_opaque_or_domain_mutated_frame() {
        assert_eq!(
            window_isolated_world_security_token_key("null".to_owned(), false),
            None
        );
        assert_eq!(
            window_isolated_world_security_token_key("https://example.test".to_owned(), true,),
            None
        );
    }
}
