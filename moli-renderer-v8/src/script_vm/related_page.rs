use super::*;

impl ScriptVm {
    pub(crate) fn complete_related_initial_empty_document(&mut self) -> Result<()> {
        anyhow::ensure!(
            self._context_host
                .borrow_mut()
                .complete_current_main_initial_empty_document(),
            "related initial Document rejected synchronous completion"
        );
        self.document_runtime.note_dom_content_loaded_dispatched();
        self.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
    }
}

impl ScriptVmDefaultWorldBootstrap {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn related_page_in_scope(
        scope: &mut v8::PinScope<'_, '_>,
        dom_host: DomHost,
        page_task_tx: RuntimePageTaskSender,
        parser_boundary_tx: tokio::sync::mpsc::UnboundedSender<PageTask>,
        resource_completion_tx: RendererResourceCompletionSender,
        loader: crate::network::context::DocumentResourceLoaderBootstrap,
        browser_context_runtime: RendererBrowserContextRuntime,
        javascript_dialog_runtime: crate::runtime::RendererJavaScriptDialogRuntime,
        isolate_bootstrap: RendererDocumentIsolateBootstrap,
        backend_node_registry: SharedRendererBackendNodeRegistry,
        env: &crate::runtime::PageVmEnvConfig,
        inherited_origin: String,
        inherited_security_token: &v8::Global<v8::Value>,
    ) -> std::result::Result<ScriptVm, ScriptVmBootstrapError> {
        let global_template = isolate_bootstrap
            .bridge_bindings
            .window_global_template(scope);
        let opaque_origin = (!env.document_policy_container.sandbox.forces_opaque_origin)
            .then(|| crate::context_bootstrap::RuntimeMessageSourceSecurity::current(scope))
            .and_then(|security| security.opaque_origin());
        let bootstrap = ScriptVmPageRealmBootstrap::new_from_dom_host(
            dom_host,
            &env.document_settings,
            page_task_tx,
            parser_boundary_tx,
            resource_completion_tx,
            loader,
            browser_context_runtime,
            env.window_identity.clone(),
            javascript_dialog_runtime,
            isolate_bootstrap,
            &[],
            backend_node_registry,
            None,
            None,
            env.top_level_storage_key.clone(),
            None,
            env.document_policy_container.clone(),
            Some(ScriptVmInitialDocumentEnvironment {
                security_token: None,
                opaque_origin,
                document_domain_override: Default::default(),
                fallback_base_url: None,
                storage_key: None,
                origin: inherited_origin.clone(),
                policy_container: env.document_policy_container.clone(),
                about_document_state: env.about_document_state.clone(),
            }),
            &env.web_storage,
        )?;
        // Noopener blank pages commit a navigation; only pages exposing an
        // opener retain a provisional initial Document and empty history.
        if bootstrap
            .renderer_page_script_environment
            .as_ref()
            .and_then(|environment| environment.opener_in_scope(scope))
            .is_some()
        {
            bootstrap
                .context_host
                .borrow_mut()
                .mark_main_document_initial_empty();
        }
        let (bootstrap, context) =
            bootstrap.default_world_in_entered_scope(scope, global_template)?;
        // A propagated origin sandbox gives the popup a fresh opaque origin.
        // Keep its unique token; copying the opener's token would bypass SOP.
        if !env.document_policy_container.sandbox.forces_opaque_origin {
            let token = v8::Local::new(scope, inherited_security_token);
            context.set_security_token(token);
        }
        {
            let scope = &mut v8::ContextScope::new(scope, context);
            crate::context_bootstrap::set_window_navigator_identity(scope, &env.navigator_identity)
                .map_err(|error| {
                    Box::new((error, bootstrap.document_runtime.dom_host().clone()))
                })?;
            let global = context.global(scope);
            crate::context_bootstrap::set_window_origin_runtime_state(
                scope,
                global,
                &inherited_origin,
            )
            .map_err(|error| Box::new((error, bootstrap.document_runtime.dom_host().clone())))?;
        }
        let mut vm = bootstrap.finish_in_scope(scope);
        vm.set_initial_storage_backends_in_scope(
            context,
            env.indexed_db_manager.clone(),
            env.storage_bucket_store.clone(),
        );
        Ok(vm)
    }
}

impl ScriptVmPageRealmBootstrap {
    fn default_world_in_entered_scope<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_, ()>,
        global_template: v8::Local<'s, v8::ObjectTemplate>,
    ) -> std::result::Result<
        (ScriptVmDefaultWorldBootstrap, v8::Local<'s, v8::Context>),
        ScriptVmBootstrapError,
    > {
        let Self {
            inherited_security_token: _,
            initialize_main_world: _,
            resource_owner_id,
            promise_reject_dispatch,
            page_inspector,
            renderer_document_isolate,
            renderer_document_isolate_teardown,
            document_runtime,
            root_frame_id,
            context_host,
            prebootstrapped_child_default_contexts,
            popup_default_contexts,
            page_context_cancel_tx,
            post_domcontentloaded_page_task_tx,
            page_runtime_wake_tx,
            storage_bucket_store,
            renderer_page_script_environment,
            reuse_main_window_proxy,
        } = self;
        assert!(
            !reuse_main_window_proxy,
            "a synchronous popup creates its initial WindowProxy"
        );
        let environment = renderer_page_script_environment
            .clone()
            .expect("a related Page must retain its exact script environment");
        let context_bootstrap = match ScriptVmContextBootstrap::new_main_default_in_scope(
            scope,
            global_template,
            context_host.clone(),
            resource_owner_id,
            &promise_reject_dispatch,
            storage_bucket_store.clone(),
            environment,
        ) {
            Ok(context) => context,
            Err(error) => {
                return Err(Box::new((
                    error,
                    recover_bootstrap_dom_host_from_holder(
                        renderer_document_isolate,
                        renderer_document_isolate_teardown,
                        context_host,
                        document_runtime,
                    ),
                )));
            }
        };
        let runtime = context_bootstrap.into_runtime();
        let local_context = v8::Local::new(scope, &runtime.context);
        context_host
            .borrow_mut()
            .install_page_default_context(scope, local_context);
        let scope = &mut v8::ContextScope::new(scope, local_context);
        crate::context_bootstrap::initialize_main_session_history(scope);
        let baseline = (|| {
            let global = local_context.global(scope);
            let timing = context_host.borrow().document_timing_snapshot();
            crate::context_bootstrap::bind_document_performance(scope, global, timing)?;
            let baseline = ScriptVmDefaultWorldBootstrap::capture_baseline_globals_in_scope(scope)?;
            let mut host = context_host.borrow_mut();
            let binding = host
                .current_window_execution_context_binding(
                    scope,
                    crate::native_bridge::OwnerDispatchScope::Top,
                )
                .ok_or_else(|| {
                    anyhow!("related Page LocalWindow execution context is unavailable")
                })?;
            host.register_window_execution_context(binding);
            Ok(baseline)
        })();
        let baseline_globals = match baseline {
            Ok(baseline) => baseline,
            Err(error) => {
                drop(page_inspector);
                drop(runtime);
                drop(promise_reject_dispatch);
                return Err(Box::new((
                    error,
                    recover_bootstrap_dom_host_from_holder(
                        renderer_document_isolate,
                        renderer_document_isolate_teardown,
                        context_host,
                        document_runtime,
                    ),
                )));
            }
        };
        Ok((
            ScriptVmDefaultWorldBootstrap {
                main_world: MainWorld::Ready {
                    runtime,
                    _baseline_globals: baseline_globals,
                },
                resource_owner_id,
                promise_reject_dispatch,
                page_inspector,
                renderer_document_isolate,
                renderer_document_isolate_teardown,
                document_runtime,
                root_frame_id,
                context_host,
                prebootstrapped_child_default_contexts,
                popup_default_contexts,
                page_context_cancel_tx,
                post_domcontentloaded_page_task_tx,
                page_runtime_wake_tx,
                storage_bucket_store,
                renderer_page_script_environment,
            },
            local_context,
        ))
    }
}

impl ScriptVm {
    fn set_initial_storage_backends_in_scope(
        &mut self,
        context: v8::Local<'_, v8::Context>,
        manager: Option<crate::context_bootstrap::WeakIndexedDbManager>,
        storage: Option<crate::context_bootstrap::SharedStorageBucketStore>,
    ) {
        self.indexed_db_manager = manager.clone();
        self._context_host
            .borrow_mut()
            .set_indexed_db_manager(manager.clone());
        crate::context_bootstrap::set_indexed_db_manager_for_context(context, manager);
        if let Some(storage) = storage {
            self.storage_bucket_store = storage.clone();
            self._context_host
                .borrow_mut()
                .set_storage_bucket_store(storage.clone());
            crate::context_bootstrap::set_storage_bucket_store_for_context(context, Some(storage));
        }
    }

    pub(crate) fn materialize_related_page_inspector_context(
        &mut self,
        root_frame_id: Option<String>,
        main_document_commit: Option<crate::runtime::RendererMainDocumentCommit>,
        _restores: &[crate::runtime::RendererInspectorSessionRestoreSnapshot],
    ) -> Result<()> {
        let environment = self
            .renderer_page_script_environment
            .as_ref()
            .ok_or_else(|| anyhow!("related Page lost its script environment"))?
            .clone();
        let journal = environment.output_journal();
        let deferred_records = journal.take_unpublished_records_for_initial_context_adoption()?;
        if let Some(transport) = self
            ._context_host
            .borrow()
            .browser_context_runtime()
            .renderer_output_transport_sender()
        {
            journal.bind_transport(transport);
        }
        self.root_frame_id = root_frame_id;
        let isolate = self.renderer_document_isolate.clone();
        let inspector_isolate = isolate.clone();
        let context = &self
            .main_world
            .current()
            .ok_or_else(|| anyhow!("related Page adoption requires its initialized Window realm"))?
            .context;
        let document_url = self.document_runtime.document_url().clone();
        let root_frame_id = self.root_frame_id.as_deref();
        let source_document = self
            ._context_host
            .borrow()
            .root_document_lifecycle_identity();
        let page_inspector = &mut self.page_inspector;
        isolate.with_renderer_document_isolate_and_inspector_mut(|isolate, backend| {
            #[cfg(feature = "devtools")]
            page_inspector.reattach_v8_sessions(backend, _restores);
            if let Some(commit) = main_document_commit {
                journal.append(crate::runtime::PendingRendererOutputRecord::observation(
                    None,
                    crate::runtime::RendererProtocolObservation::MainDocumentCommit {
                        source_document: source_document.expect(
                            "a committed related Page retains its native Document identity",
                        ),
                        commit,
                    },
                ));
            }
            let scope = pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = v8::Local::new(scope, context);
            let default_context = v8::Global::new(scope, context);
            let registered_context = v8::Global::new(scope, context);
            let scope = &mut v8::ContextScope::new(scope, context);
            page_inspector.attach_context(
                scope,
                inspector_isolate,
                backend,
                context,
                default_context,
                registered_context,
                &document_url,
                root_frame_id,
            );
        });
        journal.append_records(deferred_records);
        Ok(())
    }
}
