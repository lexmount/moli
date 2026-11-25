use super::*;
use crate::runtime::AuxiliaryNavigationOwner;
use crate::types::SubresourceInterceptionClasses;

pub(crate) struct OpenedRendererWindow<'s> {
    pub(crate) window_proxy: v8::Local<'s, v8::Object>,
    pub(crate) window: Option<crate::runtime::RendererAuxiliaryWindow>,
    pub(crate) name: crate::runtime::RendererBrowsingContextName,
    pub(crate) pending_page: Option<crate::runtime::RendererPendingAuxiliaryPage>,
    pub(crate) same_origin_with_target: Option<bool>,
    pub(crate) session_storage: Option<SharedWebStorageStore>,
    pub(crate) initial_storage_key: Option<MoliStorageKey>,
    pub(crate) initial_document_environment:
        Option<crate::runtime::RendererCapturedDocumentEnvironment>,
}

impl<'s> OpenedRendererWindow<'s> {
    pub(crate) fn into_activation(
        self,
        activation: RendererPendingPopupActivation,
        initiator: crate::runtime::RendererNavigationInitiator,
    ) -> RendererPendingPopupActivation {
        activation
            .with_navigation_initiator(initiator)
            .with_browsing_context_name(self.name)
            .with_same_origin_target(self.same_origin_with_target)
            .with_initial_document_environment(self.initial_document_environment)
            .with_auxiliary_window(self.window)
            .with_pending_auxiliary_page(self.pending_page)
            .with_initial_auxiliary_state(self.session_storage, self.initial_storage_key)
    }

    /// Admit renderer-owned navigation before returning the WindowProxy to script.
    /// Returns true for a javascript: URL, which is hidden from browser navigation.
    #[cfg_attr(
        not(feature = "molio"),
        expect(
            unused_variables,
            reason = "only molio schedules related-popup navigation here"
        )
    )]
    pub(crate) fn queue_navigation(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        href: &str,
        initiator: &crate::runtime::RendererNavigationInitiator,
        navigation_owner: AuxiliaryNavigationOwner,
        source_element: Option<v8::Local<'s, v8::Object>>,
        user_initiated: bool,
    ) -> bool {
        let Ok(url) = Url::parse(href) else {
            return false;
        };
        if url.scheme() == "javascript" {
            let host = crate::util::context_host_ptr_from_window_object(scope, self.window_proxy)
                .expect("a related Window retains its native host");
            // Run the URL after the opening script returns, without a network load.
            unsafe { &mut *host }.record_pending_location_navigation(url, None, None);
            return true;
        }
        #[cfg(feature = "molio")]
        if navigation_owner == AuxiliaryNavigationOwner::Renderer
            && (self.pending_page.is_none() || !moli_url::is_about_blank(&url))
        {
            crate::context_bootstrap::queue_related_popup_navigation(
                scope,
                self.window_proxy,
                url,
                self.same_origin_with_target == Some(true),
                crate::native_bridge::LocationNavigationSource {
                    initiator: initiator.clone(),
                    initial_document_environment: self.initial_document_environment.clone(),
                },
                source_element,
                user_initiated,
            );
        }
        false
    }

    pub(crate) fn prepare_navigation_activation(&self, scope: &mut v8::PinScope<'s, '_>) -> bool {
        if self
            .window
            .as_ref()
            .is_some_and(|window| window.is_closed())
            || crate::context_bootstrap::navigation_unload_event_active(scope, self.window_proxy)
        {
            return false;
        }
        if self.pending_page.is_some() {
            return true;
        }
        let Some(context) = self.window_proxy.get_creation_context(scope) else {
            return false;
        };
        let Some(host_ptr) = crate::util::context_host_ptr_from_context_slot(context) else {
            return false;
        };
        let scope = &mut v8::ContextScope::new(scope, context);
        unsafe { &mut *host_ptr }.dispatch_main_document_tree_beforeunload(scope)
    }
}

impl PageScriptHost {
    pub(crate) fn auxiliary_page_navigation_owner(&self) -> Option<AuxiliaryNavigationOwner> {
        self.page_script_environment()?.auxiliary_allocator()?;
        self.browser_context_runtime.auxiliary_navigation_owner()
    }

    /// Capture the source Document before a related Window switches to the
    /// destination realm. Named window.open and Location navigation share the
    /// same inheritance capability, including target frame restrictions.
    pub(crate) fn capture_blank_navigation_environment<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        creator: v8::Local<'s, v8::Object>,
        creator_child_handle: Option<DomHandle>,
        href: &str,
        creator_base_url: Url,
        mut policy: DocumentPolicyContainer,
        target_sandbox: Option<DocumentSandboxPolicy>,
    ) -> Result<Option<crate::runtime::RendererCapturedDocumentEnvironment>> {
        if href.is_empty() || !moli_url::is_about_blank(&Url::parse(href)?) {
            return Ok(None);
        }
        let Some(environment) = self.page_script_environment() else {
            return Ok(None);
        };
        let Some(allocator) = environment.auxiliary_allocator() else {
            return Ok(None);
        };
        if let Some(sandbox) = target_sandbox {
            policy.sandbox = policy
                .sandbox
                .with_response_content_security_policy(sandbox);
        }
        let storage_scope = self.lightweight_popup_storage_scope_for_initiated_navigation(
            scope,
            Some(creator),
            creator_child_handle,
            &about_blank_url(),
            policy.sandbox.forces_opaque_origin,
        );
        policy.document_referrer = Url::parse(&policy.document_referrer)
            .ok()
            .and_then(|source| {
                moli_fetch::referrer_value(
                    &source,
                    &about_blank_url(),
                    None,
                    policy.referrer_policy.as_deref(),
                )
            })
            .unwrap_or_default();
        let inherited = crate::script_vm::ScriptVmInitialDocumentEnvironment::inherited_in_scope(
            scope,
            creator,
            storage_scope.origin().to_owned(),
            storage_scope.storage_key().clone(),
            creator_base_url,
            policy,
        )?;
        allocator
            .capture_document_environment(
                &environment,
                inherited,
                crate::context_bootstrap::window_realm_secure_context_available(scope, creator),
            )
            .map(Some)
    }

    pub(crate) fn open_renderer_owned_auxiliary_window<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        creator: v8::Local<'s, v8::Object>,
        exposes_opener: bool,
        creator_child_handle: Option<DomHandle>,
        target_name: &str,
        href: &str,
        #[cfg(feature = "molio")] disposition: crate::runtime::RendererPopupDisposition,
        initiator_origin: &moli_url::WebOrigin,
        creator_base_url: Url,
        mut policy: DocumentPolicyContainer,
        update_existing_opener: bool,
        initial_viewport: Option<moli_page_types::ViewportSurface>,
    ) -> Result<OpenedRendererWindow<'s>> {
        let environment = self
            .page_script_environment()
            .ok_or_else(|| anyhow::anyhow!("auxiliary creator Page is retired"))?;
        // Suppressing the opener must not discard an existing named target
        // or rewrite its current opener.
        if let Some(name) = trackable_lightweight_popup_window_name(target_name)
            && let Some(existing) =
                environment.named_related_window(&name, self.browsing_context_name())
        {
            if update_existing_opener && exposes_opener {
                existing.set_opener(Some(v8::Global::new(scope, creator)));
            }
            let identity = existing.window_identity();
            let window = identity.auxiliary_window().cloned();
            let name = identity.name().clone();
            let window_proxy = existing.window_proxy_in_scope(scope)?;
            // Tuple origins come from the Documents, independently of URL or
            // document.domain. Tokens disambiguate inherited opaque origins.
            let same_origin_with_target = creator
                .get_creation_context(scope)
                .zip(window_proxy.get_creation_context(scope))
                .and_then(|(source, target)| {
                    let host = crate::util::context_host_ptr_from_context_slot(target)?;
                    let target_origin = moli_url::WebOrigin::from_serialized(
                        &unsafe { &*host }.main_document_security_origin(),
                    );
                    Some(
                        if initiator_origin.is_opaque() && target_origin.is_opaque() {
                            source
                                .get_security_token(scope)
                                .strict_equals(target.get_security_token(scope))
                        } else {
                            initiator_origin.same_origin(&target_origin)
                        },
                    )
                });
            let initial_document_environment = self.capture_blank_navigation_environment(
                scope,
                creator,
                creator_child_handle,
                href,
                creator_base_url,
                policy,
                window.as_ref().map(|window| window.frame_sandbox()),
            )?;
            return Ok(OpenedRendererWindow {
                window_proxy,
                window,
                name,
                pending_page: None,
                same_origin_with_target,
                session_storage: None,
                initial_storage_key: None,
                initial_document_environment,
            });
        }
        let allocator = environment
            .auxiliary_allocator()
            .ok_or_else(|| anyhow::anyhow!("auxiliary creator Page has no allocator"))?;
        let requested_url = if href.is_empty() {
            about_blank_url()
        } else {
            Url::parse(href)?
        };
        let initial_url = if moli_url::is_about_blank(&requested_url) {
            requested_url
        } else {
            about_blank_url()
        };
        policy.document_referrer = Url::parse(&policy.document_referrer)
            .ok()
            .and_then(|source| {
                moli_fetch::referrer_value(
                    &source,
                    if exposes_opener {
                        &source
                    } else {
                        &initial_url
                    },
                    None,
                    policy.referrer_policy.as_deref(),
                )
            })
            .unwrap_or_default();
        let base_url = if exposes_opener {
            lightweight_popup_initial_base_url(&initial_url, creator_base_url)
        } else {
            initial_url.clone()
        };
        let sandbox = creator_child_handle.and_then(|handle| {
            self.popup_sandbox_policy_for_source(OwnerDispatchScope::Child(handle))
        });
        if policy.sandbox.allows_popups_to_escape {
            policy.sandbox = DocumentSandboxPolicy::default();
        }
        inherit_lightweight_popup_opener_sandbox(&mut policy.sandbox, sandbox);
        let storage_scope = self.lightweight_popup_storage_scope_for_initiated_navigation(
            scope,
            Some(creator),
            creator_child_handle,
            &initial_url,
            policy.sandbox.forces_opaque_origin,
        );
        let session_storage = if exposes_opener {
            self.cloned_lightweight_popup_session_storage_store(
                scope,
                creator,
                creator_child_handle,
                &storage_scope,
            )
        } else {
            new_shared_web_storage_store()
        };
        self.browser_context_runtime.track_web_storage(
            &session_storage,
            moli_web_storage::WebStorageAreaKind::Session,
        );
        let source_loader = self
            .document_resource_loader_for_dispatch_scope(
                creator_child_handle.map_or(OwnerDispatchScope::Top, OwnerDispatchScope::Child),
            )
            .ok_or_else(|| anyhow::anyhow!("auxiliary creator Document has no resource authority"))?
            .clone();
        let loader = source_loader
            .request_client()
            .fork_with_isolated_page_network_policy();
        let window = self
            .browser_context_runtime
            .new_auxiliary_window_with_sandbox(policy.sandbox, initial_viewport);
        let name = if exposes_opener {
            crate::runtime::RendererBrowsingContextName::new_auxiliary(self.browsing_context_name())
        } else {
            crate::runtime::RendererBrowsingContextName::default()
        };
        name.set(trackable_lightweight_popup_window_name(target_name).unwrap_or_default());
        #[cfg(feature = "molio")]
        let document_activity = match (
            self.browser_context_runtime.auxiliary_navigation_owner(),
            disposition,
        ) {
            (
                Some(AuxiliaryNavigationOwner::Renderer),
                crate::runtime::RendererPopupDisposition::Background,
            ) => moli_page_types::DocumentActivity::new(false, false),
            _ => moli_page_types::DocumentActivity::default(),
        };
        let viewport_surface = match self.browser_context_runtime.auxiliary_navigation_owner() {
            Some(AuxiliaryNavigationOwner::Browser) => {
                self.browser_context_runtime.default_viewport_surface()
            }
            _ => self.viewport_surface(),
        };
        let about_document_state = self
            .capture_about_document_state(
                creator_child_handle.map_or(OwnerDispatchScope::Top, OwnerDispatchScope::Child),
                &initial_url,
                None,
            )
            .map(|state| {
                crate::runtime::RendererAboutDocumentState::new(
                    state.origin().clone(),
                    base_url.clone(),
                    policy.clone(),
                )
            });
        let env = crate::runtime::PageVmEnvConfig {
            window_identity: crate::runtime::RendererPageWindowIdentity::new(
                name.clone(),
                Some(window.clone()),
            ),
            root_frame_id: None,
            main_document_commit: None,
            top_level_storage_key: Some(storage_scope.storage_key().clone()),
            web_storage: crate::RendererWebStorageHandles::new(
                self.web_storage_store(),
                session_storage.clone(),
            ),
            document_start_scripts: Vec::new(),
            runtime_bindings: Vec::new(),
            runtime_inspector_session_restore_snapshots: Vec::new(),
            runtime_isolated_worlds: Vec::new(),
            permission_overrides: Vec::new(),
            extra_http_headers: Default::default(),
            navigator_identity: loader.browser_identity().clone(),
            document_policy_container: policy.clone(),
            document_default_language: None,
            document_last_modified: None,
            document_response_status: None,
            document_settings: moli_page_types::DocumentSettings {
                #[cfg(feature = "molio")]
                document_activity,
                script_execution_disabled: !policy.sandbox.allows_scripts,
                debugger_enabled: self.dom_debugger_state.debugger_pauses_enabled(),
                navigator_overrides: self.navigator_overrides().clone(),
                viewport_surface: initial_viewport.or(viewport_surface),
                ..Default::default()
            },
            network_offline: false,
            blocked_url_patterns: Vec::new(),
            indexed_db_manager: self.indexed_db_manager(),
            storage_bucket_store: Some(self.storage_bucket_store()),
            fetch_subresource_interception_classes: SubresourceInterceptionClasses::NONE,
            layout_configuration: Default::default(),
            wpt_extensions_enabled: false,
            navigation_bootstrap_entry: None,
            navigation_history_source: None,
            about_document_state,
            history_policy_container: None,
            reserved_service_worker_client_id: None,
        };
        let mut dom_host = crate::dom::native::DomHost::from_dom(
            crate::parser::HtmlParser::with_scripting_enabled(policy.sandbox.allows_scripts).parse(
                initial_url,
                "<!doctype html><html><head></head><body></body></html>".to_owned(),
            ),
        );
        let document = dom_host.document_handle();
        dom_host.set_document_fallback_base_url_for_handle(document, Some(base_url));
        let creator_context = creator
            .get_creation_context(scope)
            .ok_or_else(|| anyhow::anyhow!("auxiliary creator has no live creation context"))?;
        let inherited_security_token =
            v8::Global::new(scope, creator_context.get_security_token(scope));
        let init = crate::runtime::RendererRelatedInitialEmptyPageInit {
            dom_host,
            loader,
            env,
            inherited_origin: storage_scope.origin().to_owned(),
            inherited_security_token,
            opener: exposes_opener.then(|| v8::Global::new(scope, creator)),
        };
        let (pending, window_proxy) =
            allocator.stage_in_scope(scope, &environment, &self.bridge.bindings, init)?;
        if !policy.sandbox.forces_opaque_origin {
            let target = crate::util::context_host_ptr_from_window_object(scope, window_proxy)
                .expect("a related Window retains its native host");
            unsafe { &mut *target }.document_domain_override =
                self.inherited_document_domain(creator_child_handle);
        }
        Ok(OpenedRendererWindow {
            window_proxy,
            window: Some(window),
            name,
            pending_page: Some(pending),
            same_origin_with_target: None,
            session_storage: Some(session_storage),
            initial_storage_key: Some(storage_scope.storage_key().clone()),
            initial_document_environment: None,
        })
    }
}
