use super::*;

impl ScriptVm {
    pub(crate) fn initial_window_transition_for_commit(
        &self,
        origin: &str,
        policy: &crate::document_runtime::DocumentPolicyContainer,
        inherited: Option<&ScriptVmInitialDocumentEnvironment>,
    ) -> Result<crate::frame_owner_model::FrameDocumentLocalWindowTransition> {
        // No WindowProxy or realm has been exposed, so there is no JS identity to retain.
        let Some(runtime) = self.current_main_world() else {
            return Ok(
                crate::frame_owner_model::FrameDocumentLocalWindowTransition::ReplaceLocalWindow,
            );
        };
        // Serialized opaque origins are all "null". Compare the inherited
        // identity instead, so a shared opaque origin can reuse its Window
        // without treating independently sandboxed documents as same-origin.
        let inherited_opaque_origin_matches = if origin == "null"
            && let Some(token) =
                inherited.and_then(|environment| environment.security_token.as_ref())
        {
            self.renderer_document_isolate
                .with_entered_renderer_document_isolate(|isolate| {
                    let scope = pin!(v8::HandleScope::new(isolate));
                    let scope = &mut scope.init();
                    let context = v8::Local::new(scope, &runtime.context);
                    let token = v8::Local::new(scope, token);
                    Ok(context.get_security_token(scope).strict_equals(token))
                })?
        } else {
            false
        };
        let inherited_origin = inherited.and_then(|environment| {
            let mut origin = environment.about_document_state.as_ref()?.origin().clone();
            if let crate::native_bridge::WindowAccessOrigin::Tuple {
                document_domain, ..
            } = &mut origin
            {
                *document_domain = environment.document_domain_override.get();
            }
            Some(origin)
        });
        Ok(self
            ._context_host
            .borrow()
            .main_document_local_window_transition_for_commit(
                origin,
                inherited_opaque_origin_matches,
                inherited_origin.as_ref(),
                policy,
            ))
    }

    /// Replace the initial Document while retaining this Window's actual V8
    /// Context, native host and DOM handles. No globals or intrinsics are copied.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn commit_initial_empty_document_in_current_window(
        &mut self,
        bootstrap_document: &DomHost,
        page_task_tx: RuntimePageTaskSender,
        _parser_boundary: tokio::sync::mpsc::UnboundedSender<PageTask>,
        resource_completion: RendererResourceCompletionSender,
        loader_bootstrap: crate::network::context::DocumentResourceLoaderBootstrap,
        env: &crate::runtime::PageVmEnvConfig,
        bootstrap: RendererDocumentIsolateBootstrap,
    ) -> Result<()> {
        let document = bootstrap_document
            .dom()
            .document()
            .ok_or_else(|| anyhow!("new main Document is missing"))?;
        let document_url = bootstrap_document
            .document_url()
            .cloned()
            .ok_or_else(|| anyhow!("new main Document URL is missing"))?;
        let transition = self
            ._context_host
            .borrow_mut()
            .prepare_initial_main_document_owner_transition()
            .ok_or_else(|| anyhow!("initial main Document has no current owner"))?;
        self.commit_main_document_with_replaced_inspector(
            transition,
            bootstrap,
            env,
            &document_url,
            |vm, inherited| {
                let mut dom_host = vm.document_runtime.dom_host().clone();
                let document_handle = dom_host.replace_main_document(document);
                if let Some(base) = inherited
                    .as_ref()
                    .and_then(|environment| environment.fallback_base_url.clone())
                {
                    dom_host.set_document_fallback_base_url_for_handle(document_handle, Some(base));
                }
                let sandbox = env.document_policy_container.sandbox;
                let origin = sandbox.document_origin(
                    &document_url,
                    inherited.as_ref().map(ScriptVmInitialDocumentEnvironment::origin),
                );
                let base_url = dom_host
                    .document_base_url_for_handle(document_handle)
                    .unwrap_or_else(|| document_url.clone());
                vm._context_host
                    .borrow_mut()
                    .commit_initial_main_document_in_current_window(
                        transition,
                        document_handle,
                        document_url.clone(),
                    )
                    .ok_or_else(|| anyhow!("initial main Document changed during commit"))?;
                let author_styles_disabled = loader_bootstrap.author_styles_disabled();
                let mut runtime = DocumentRuntime::from_main_frame_dom_host(
                    dom_host,
                    transition.current_owner(),
                    Some(page_task_tx.page_task_sender()),
                    #[cfg(test)]
                    _parser_boundary,
                    page_task_tx.stylesheet_task_sender(),
                    page_task_tx.main_parser_continuation_sender(),
                );
                runtime.set_initial_document_policy_container(env.document_policy_container.clone());
                runtime.set_author_styles_disabled(author_styles_disabled);
                runtime.initialize_new_document_policy(
                    env.document_policy_container.clone(),
                    env.document_settings.bypass_content_security_policy,
                );
                runtime.retain_performance_clock_from_initial_document(&vm.document_runtime);
                runtime.retain_event_targets_from_initial_document(&mut vm.document_runtime);
                // PageScriptHost and retained native wrappers point into this allocation.
                // Replace its contents while keeping the allocation's address stable.
                *vm.document_runtime = runtime;
                vm.post_domcontentloaded_page_task_tx = page_task_tx.page_task_sender();
                vm.page_runtime_wake_tx = page_task_tx.page_runtime_wake_sender();
                {
                    let mut host = vm._context_host.borrow_mut();
                    if let Some(environment) = inherited.as_ref() {
                        host.inherit_document_domain_override(
                            environment.document_domain_override.clone(),
                        );
                    }
                    host.set_main_about_document_state(
                        inherited
                            .as_ref()
                            .and_then(|environment| environment.about_document_state.clone())
                            .or_else(|| env.about_document_state.clone()),
                    );
                    host.rebind_initial_main_document_senders(
                        resource_completion,
                        page_task_tx.top_level_navigation_handoff_sender(),
                        page_task_tx.service_worker_task_sender(),
                    );
                    host.adopt_initial_document_service_worker_client(
                        transition,
                        env.reserved_service_worker_client_id,
                    );
                    host.retire_document_resource_loader(
                        crate::native_bridge::WindowDocumentOwner::Frame(
                            transition.retired_owner(),
                        ),
                    );
                    let loader = loader_bootstrap.commit(
                        crate::network::context::DocumentFetchContext::new(
                            crate::native_bridge::WindowDocumentOwner::Frame(
                                transition.current_owner(),
                            ),
                            document_url.clone(),
                            base_url,
                            origin,
                        ).with_sandboxed_origin(sandbox.forces_opaque_origin),
                    );
                    host.register_main_document_resource_loader(&loader);
                    vm.document_runtime
                        .set_service_worker_connected_link_context(
                            host.browser_context_runtime(),
                            host.service_worker_client_id(),
                        );
                }
                vm.with_default_context_scope(|scope, host_ptr| {
                    crate::native_bridge::PageScriptHost::rebind_service_worker_containers_after_navigation(
                        scope, host_ptr, transition.retired_owner(), transition.current_owner(),
                    );
                    Ok(())
                })?;
                let context = &vm.main_world.current()
                    .ok_or_else(|| anyhow!("initial Window reuse requires an existing realm"))?.context;
                vm.renderer_document_isolate
                    .with_entered_renderer_document_isolate(|isolate| {
                        let scope = pin!(v8::HandleScope::new(isolate));
                        let scope = &mut scope.init();
                        let context = v8::Local::new(scope, context);
                        let scope = &mut v8::ContextScope::new(scope, context);
                        let window = context.global(scope);
                        {
                            let mut host = vm._context_host.borrow_mut();
                            crate::native_bridge::WindowEnvironmentSettings::bind_current_main_document(scope, &host)
                                .ok_or_else(|| anyhow!("retained Window has no current Document settings"))?;
                            let host_ptr = &mut *host as *mut PageScriptHost;
                            let document = host.native_bridge_mut()
                                .wrap_handle(scope, host_ptr, document_handle)
                                .ok_or_else(|| anyhow!("retained Window Document could not be wrapped"))?;
                            crate::util::set_private_value(
                                scope,
                                window,
                                crate::context_bootstrap::WINDOW_DOCUMENT_SLOT,
                                document.into(),
                            );
                        }
                        crate::context_bootstrap::reset_window_location_history_navigation_runtime_state(
                            scope,
                            window,
                            document_url.as_str(),
                        )?;
                        Ok(())
                    })?;
                Ok(())
            },
        )
    }
}
