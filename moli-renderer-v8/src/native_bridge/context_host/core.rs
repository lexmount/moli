use super::*;
use crate::context_bootstrap::{
    capture_navigation_entry_seed_for_holder, install_navigation_bootstrap_entry_for_holder,
    publish_top_level_navigation_history,
};
use crate::page_task_queue::RendererPageModuleReactionEvent;
use crate::runtime::RendererLifecycleStartReason;
use moli_page_types::{NavigationSourceDocument, replace_navigation_entry_seed_for_javascript_url};

fn slotchange_microtask_callback(
    scope: &mut v8::PinScope<'_, '_>,
    _args: v8::FunctionCallbackArguments<'_>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(host_ptr) = crate::util::context_host_ptr_from_global_bridge(scope) else {
        return;
    };
    crate::observer_runtime::flush_slotchange_microtask(scope, host_ptr);
}

impl PageScriptHost {
    pub(crate) fn initialize_native_bridge_bindings(
        &mut self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        global: v8::Local<'_, v8::ObjectTemplate>,
        cross_origin: v8::Local<'_, v8::ObjectTemplate>,
    ) {
        self.bridge
            .bindings
            .initialize_if_needed(scope, global, cross_origin);
    }

    pub(crate) fn mark_main_document_initial_empty(&mut self) {
        assert!(moli_url::is_about_blank(self.document_url()));
        self.frame_owner_store.mark_main_document_initial_empty();
        self.initial_empty_main_document = true;
    }

    pub(crate) fn main_document_is_initial_empty(&self) -> bool {
        self.initial_empty_main_document
    }

    pub(crate) fn main_document_has_committed_navigation(&self) -> bool {
        self.frame_owner_store
            .main_document_has_committed_navigation()
    }

    pub(crate) fn complete_current_main_initial_empty_document(&mut self) -> bool {
        self.frame_owner_store
            .complete_current_main_initial_empty_document()
    }

    pub(crate) fn rebind_initial_main_document_senders(
        &mut self,
        resource: RendererResourceCompletionSender,
        navigation: crate::page_task_queue::RendererTopLevelNavigationHandoffSender,
        service_worker: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
    ) {
        self.document_resource_loaders
            .rebind_response_link_sender(resource.clone());
        self.resource_completion_tx = resource;
        self.top_level_navigation_handoff_tx = navigation;
        self.service_worker_task_tx = service_worker;
        self.page_task_capabilities
            .take()
            .expect("a reused Window must have its previous complete Page task capabilities");
        // The reused Window's completion sender still names the previous Page document.
        self.frame_owner_store.clear_document_completion_route();
    }

    pub(crate) fn rebind_initial_window_debugger(
        &mut self,
        scheduler: crate::script_vm::RendererDomDebuggerPauseScheduler,
    ) {
        self.dom_debugger_state.rebind_pause_scheduler(scheduler);
    }

    pub(crate) fn main_document_local_window_transition_for_commit(
        &self,
        origin: &str,
        inherited_opaque_origin_matches: bool,
        inherited_origin: Option<&super::WindowAccessOrigin>,
        policy: &crate::document_runtime::DocumentPolicyContainer,
    ) -> crate::frame_owner_model::FrameDocumentLocalWindowTransition {
        let same_origin = inherited_opaque_origin_matches
            || if let Some(origin @ super::WindowAccessOrigin::Tuple { .. }) = inherited_origin {
                self.main_window_access_origin()
                    .is_some_and(|current| current.can_access(origin))
            } else {
                self.document_domain_override.get().is_none()
                    && moli_url::WebOrigin::from_serialized(&self.main_document_security_origin())
                        .same_origin(&moli_url::WebOrigin::from_serialized(origin))
            };
        crate::frame_owner_model::FrameDocumentLocalWindowTransition::for_document_commit(
            self.initial_empty_main_document,
            same_origin
                && self.window_agent_cluster(OwnerDispatchScope::Top)
                    == self.window_agent_cluster_for_policy(
                        OwnerDispatchScope::Top,
                        policy,
                        origin.to_owned(),
                    ),
            self.document_policy_container(),
            policy,
        )
    }

    pub(crate) fn prepare_initial_main_document_owner_transition(
        &mut self,
    ) -> Option<crate::frame_owner_model::MainDocumentOwnerTransition> {
        assert!(self.initial_empty_main_document);
        self.frame_owner_store
            .prepare_initial_main_document_owner_transition()
    }

    pub(crate) fn commit_initial_main_document_in_current_window(
        &mut self,
        transition: crate::frame_owner_model::MainDocumentOwnerTransition,
        document_handle: DomHandle,
        url: Url,
    ) -> Option<crate::frame_owner_model::MainDocumentOwnerTransition> {
        assert!(self.initial_empty_main_document);
        let transition = self.frame_owner_store.replace_initial_main_document(
            transition,
            document_handle,
            url.clone(),
            url,
        )?;
        self.initial_empty_main_document = false;
        #[cfg(feature = "devtools")]
        self.retire_wheel_scroll_targets(WindowDocumentOwner::Frame(transition.retired_owner()));
        self.rebind_runtime_binding_document_owner(
            transition.retired_owner(),
            transition.current_owner(),
        );
        self.dom_agent_state
            .reset_for_document_replacement(transition.current_owner().document_id);
        self.dom_agent_state
            .sync_mutation_recording_interest(self.dom_host());
        self.style_engine
            .clear_for_document_replacement(document_handle);
        self.reset_document_layout_state();
        Some(transition)
    }

    pub(crate) fn bind_page_script_environment(
        &mut self,
        environment: &crate::script_vm::RendererPageScriptEnvironment,
    ) {
        assert_eq!(
            environment.window_identity(),
            &self.window_identity,
            "a Document must retain its Page window identity"
        );
        self.page_script_environment = Some(environment.downgrade());
    }

    pub(crate) fn page_script_environment(
        &self,
    ) -> Option<crate::script_vm::RendererPageScriptEnvironment> {
        if self.context_host_lifecycle.get() != crate::util::ContextHostLifecycle::Active {
            return None;
        }
        self.page_script_environment.as_ref()?.upgrade()
    }

    pub(crate) fn emit_diagnostic(
        &self,
        build: impl FnOnce(crate::DiagnosticSource) -> Option<crate::DiagnosticEvent>,
    ) {
        self.browser_context_runtime.diagnostics().emit(|| {
            let page_id = self.page_script_environment()?.page_id();
            build(crate::DiagnosticSource::Page { page_id })
        });
    }

    pub(crate) fn emit_script_load_failure(&self, url: &str, message: &str) {
        self.emit_diagnostic(|source| {
            Some(crate::DiagnosticEvent::script_load_failure(
                source, url, url, message,
            ))
        });
    }

    #[cfg(test)]
    pub(crate) fn bind_auxiliary_window_for_test(
        &mut self,
        window: Option<crate::runtime::RendererAuxiliaryWindow>,
    ) {
        self.window_identity = crate::runtime::RendererPageWindowIdentity::new(
            self.window_identity.name().clone(),
            window,
        );
    }

    pub(crate) fn auxiliary_window(&self) -> Option<crate::runtime::RendererAuxiliaryWindow> {
        self.window_identity.auxiliary_window().cloned()
    }

    pub(crate) fn browsing_context_is_closed(&self) -> bool {
        self.window_identity
            .auxiliary_window()
            .is_some_and(|window| window.is_closed())
            || self
                .page_script_environment
                .as_ref()
                .is_some_and(|environment| {
                    environment
                        .upgrade()
                        .is_none_or(|environment| environment.browsing_context_is_closed())
                })
    }

    pub(crate) fn request_auxiliary_window_close(
        &mut self,
        window: crate::runtime::RendererAuxiliaryWindow,
    ) -> bool {
        if window.close() {
            self.append_live_turn_items(vec![crate::runtime::RendererOutputItem::OwnerAction(
                crate::runtime::RendererOwnerAction::CloseAuxiliaryWindow(window),
            )]);
            true
        } else {
            false
        }
    }

    pub(crate) fn window_identity(&self) -> &crate::runtime::RendererPageWindowIdentity {
        &self.window_identity
    }

    pub(crate) fn browsing_context_name(&self) -> &crate::runtime::RendererBrowsingContextName {
        self.window_identity.name()
    }

    pub(crate) fn capture_node_creation_stack_trace(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) {
        if self.dom_agent_state.has_node_stack_trace_capture_interest() {
            self.record_node_creation_stack_trace(scope, handle);
        }
    }

    pub(in crate::native_bridge) fn capture_element_creation_stack_trace(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        element: v8::Local<'_, v8::Object>,
    ) {
        // Custom element construction returns a wrapper. Only resolve it
        // back to a node if a DevTools session requested creation stacks.
        if self.dom_agent_state.has_node_stack_trace_capture_interest()
            && let Ok((_, handle)) =
                crate::native_bridge::node_runtime_and_handle_from_object(scope, element)
        {
            self.record_node_creation_stack_trace(scope, handle);
        }
    }

    fn record_node_creation_stack_trace(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        handle: DomHandle,
    ) {
        let Some(document_id) = self.document_id_for_backend_node_identity_handle(handle) else {
            return;
        };
        let Some(stack) = v8::StackTrace::current_stack_trace(scope, 32) else {
            return;
        };
        let mut call_frames = Vec::with_capacity(stack.get_frame_count());
        for index in 0..stack.get_frame_count() {
            let Some(frame) = stack.get_frame(scope, index) else {
                continue;
            };
            let function_name = frame
                .get_function_name(scope)
                .map(|name| name.to_rust_string_lossy(scope))
                .unwrap_or_default();
            let url = frame
                .get_script_name_or_source_url(scope)
                .map(|name| name.to_rust_string_lossy(scope))
                .unwrap_or_default();
            let script_id = frame.get_script_id().to_string();
            let line_number = u64::try_from(frame.get_line_number())
                .unwrap_or_default()
                .saturating_sub(1);
            let column_number = u64::try_from(frame.get_column())
                .unwrap_or_default()
                .saturating_sub(1);
            call_frames.push(crate::RendererDomNodeCreationStackFrame {
                function_name,
                script_id,
                url,
                line_number,
                column_number,
            });
        }
        if call_frames.is_empty() {
            return;
        }
        self.dom_agent_state.record_node_creation_stack_trace(
            document_id,
            handle,
            crate::RendererDomNodeCreationStackTrace { call_frames },
        );
    }

    pub(crate) fn capture_node_creation_stack_traces_since(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        first_node_index: usize,
    ) {
        let node_count = self.dom_host().dom().len();
        for index in first_node_index..node_count {
            self.capture_node_creation_stack_trace(scope, DomHandle::new(index));
        }
    }

    pub(crate) fn install_page_default_context(
        &mut self,
        scope: &mut v8::PinScope<'_, '_, ()>,
        context: v8::Local<'_, v8::Context>,
    ) {
        self.page_default_context = Some(v8::Weak::new(scope, context));
        context.set_slot(std::rc::Rc::new(crate::util::MainDefaultWindowContext));
    }

    pub(crate) fn page_default_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Context>> {
        self.page_default_context
            .as_ref()
            .and_then(|context| context.to_local(scope))
    }

    pub(crate) fn initialize_new_native_node_owner_document(
        &mut self,
        document_handle: DomHandle,
        handle: DomHandle,
    ) -> Option<DomHandle> {
        // This is creation-time owner assignment for a freshly created native
        // node. User-visible adoption must go through DocumentRuntime::adopt_node(...),
        // which snapshots registry/adoptedCallback side effects before mutating.
        self.dom_host_mut().adopt_node(document_handle, handle)
    }

    pub(crate) fn create_html_element_for_document(
        &mut self,
        document: DomHandle,
        local_name: &str,
    ) -> DomHandle {
        self.dom_host_mut()
            .create_element_without_attributes_for_document(
                document,
                local_name.to_owned(),
                crate::native_bridge::document::XHTML_NS.to_owned(),
                None,
            )
    }

    pub(crate) fn set_popover_focus_restore_target(
        &mut self,
        popover: DomHandle,
        target: Option<DomHandle>,
    ) {
        self.popover_focus_restore_targets.insert(popover, target);
    }

    pub(crate) fn take_popover_focus_restore_target(
        &mut self,
        popover: DomHandle,
    ) -> Option<DomHandle> {
        self.popover_focus_restore_targets
            .remove(&popover)
            .flatten()
    }
}

impl PageScriptHost {
    pub(crate) fn new(
        runtime: &mut DocumentRuntime,
        mut frame_owner_store: FrameOwnerStore,
        bindings: NativeBridgeBindings,
        backend_node_registry: SharedRendererBackendNodeRegistry,
        dom_debugger_pause_scheduler: crate::script_vm::RendererDomDebuggerPauseScheduler,
        page_stop: Rc<Cell<bool>>,
        resource_completion_tx: RendererResourceCompletionSender,
        top_level_navigation_handoff_tx: crate::page_task_queue::RendererTopLevelNavigationHandoffSender,
        service_worker_task_tx: crate::page_task_queue::RendererPageServiceWorkerTaskSender,
        browser_context_runtime: RendererBrowserContextRuntime,
        window_identity: crate::runtime::RendererPageWindowIdentity,
        javascript_dialog_runtime: crate::runtime::RendererJavaScriptDialogRuntime,
        page_context_cancel_rx: RendererPageContextCancelReceiver,
        top_level_storage_key: Option<moli_storage_key::MoliStorageKey>,
        reserved_service_worker_client_id: Option<ServiceWorkerClientId>,
        page_network_policy: crate::network::PageNetworkPolicy,
        web_storage: &crate::RendererWebStorageHandles,
        storage_bucket_store: Option<SharedStorageBucketStore>,
    ) -> Self {
        let message_port_registry = browser_context_runtime.message_port_registry();
        let broadcast_channel_registry = browser_context_runtime.broadcast_channel_registry();
        let shared_worker_client_owner_id =
            browser_context_runtime.next_shared_worker_client_owner_id();
        let document_url = runtime.document_url().clone();
        let main_document_owner = frame_owner_store
            .current_main_document_task_owner()
            .expect("main frame owner must exist before client projection");
        assert_eq!(
            runtime.main_frame_document_task_owner(),
            Some(main_document_owner),
            "DocumentRuntime and FrameOwnerStore must admit the same main Document"
        );
        let service_worker_storage_key = top_level_storage_key
            .as_ref()
            .map(moli_storage_key::MoliStorageKey::serialized_storage_key)
            .unwrap_or_else(|| {
                super::service_workers::service_worker_first_party_storage_key(&document_url)
            });
        let service_worker_client_id = Self::register_main_service_worker_client(
            &browser_context_runtime,
            document_url,
            service_worker_storage_key,
            main_document_owner,
            service_worker_task_tx.clone(),
            reserved_service_worker_client_id,
            None,
        );
        assert!(
            frame_owner_store
                .set_current_main_service_worker_client_id(Some(service_worker_client_id,)),
            "main service worker client projection requires a current owner"
        );
        let visual_resource_generation =
            super::visual_resource_generation::VisualResourceGeneration::default();
        let mut host = Self {
            session_histories: Default::default(),
            pending_history_traversal_admissions: Default::default(),
            document_runtime: runtime as *mut DocumentRuntime,
            layout_policy: moli_page_types::LayoutPolicy::default(),
            scrollbars_hidden: false,
            document_layout_state: Rc::default(),
            realtime_layout_state: None,
            media_queries: RefCell::default(),
            layout_pass_active: Cell::new(false),
            completed_layout_pass_count: Cell::new(0),
            completed_layout_pass_time: Cell::new(std::time::Duration::ZERO),
            last_layout_pass_metrics: Cell::new(None),
            layout_snapshot_cache_hits: Cell::new(0),
            layout_snapshot_cache_misses: Cell::new(0),
            layout_snapshot_cache_publishes: Cell::new(0),
            style_viewport_generation: Cell::new(0),
            root_document_lifecycle: None,
            output_journal: None,
            native_interception_output: None,
            page_context_resources_closed: false,
            context_host_lifecycle: Rc::new(Cell::new(crate::util::ContextHostLifecycle::Active)),
            page_stop,
            deferred_context_host_release_queue: Default::default(),
            retained_document_runtime: None,
            published_document_host: false,
            page_default_context: None,
            common: Rc::new(crate::common_runtime::CommonRuntimeState::default()),
            bridge: NativeDomBridge::new(bindings),
            dom_agent_state: crate::runtime::RendererDomAgentState::new(
                backend_node_registry.clone(),
            ),
            backend_node_registry,
            #[cfg(feature = "devtools")]
            isolated_world_policies: Default::default(),
            dom_debugger_state: super::dom_debugger::DomDebuggerState::new(
                dom_debugger_pause_scheduler,
            ),
            #[cfg(test)]
            bridge_ref_count: std::rc::Rc::new(std::cell::Cell::new(0)),
            range_record_registry: range_records::RangeRecordRegistry::new(),
            value_ranges: Default::default(),
            selection_record_registry: selection_records::SelectionRecordRegistry::new(),
            executing_editing_commands: Default::default(),
            custom_elements: CustomElementStore::default(),
            custom_element_reactions: CustomElementReactionCoordinator::default(),
            child_custom_elements: HashMap::new(),
            scoped_custom_elements: HashMap::new(),
            foreign_custom_elements: HashMap::new(),
            custom_element_registry_bindings: None,
            custom_element_registry_references_enabled: Cell::new(false),
            custom_element_registry_references_version: Cell::new(None),
            parser_defined_autonomous_custom_elements: VecDeque::new(),
            parser_custom_element_handoff_replacements: HashMap::new(),
            scoped_custom_element_registry_wrappers: HashMap::new(),
            custom_element_registry_associations: LinkedHashMap::new(),
            scoped_custom_element_registry_documents: HashSet::new(),
            next_scoped_custom_elements_registry_id: 1,
            observers: ObserverStore::default(),
            child_browsing_contexts: IndexMap::new(),
            object_fallback_bootstraps: HashMap::new(),
            embedded_content_csp_admissions: HashMap::new(),
            frame_owner_store,
            inert_document_execution_contexts: None,
            frame_parser_classic_scripts: FrameParserClassicScriptRunnerStore::default(),
            frame_parser_deferred_script_order: FrameParserDeferredScriptOrderStore::default(),
            child_document_script_schedulers: FrameDocumentScriptSchedulerStore::default(),
            html_fragment_module_loads: Default::default(),
            child_document_parsers: ChildDocumentParserStore::default(),
            child_window_proxy_records: ChildWindowProxyRecords::default(),
            top_window_opener: None,
            window_default_context_bootstrap: None,
            #[cfg(test)]
            force_child_default_context_preflight_failure: false,
            #[cfg(test)]
            force_reused_isolated_proxy_bootstrap_failure: std::cell::Cell::new(false),
            child_browsing_context_document_handles: HashMap::new(),
            document_domain_override: DocumentDomainState::default(),
            about_document_state: None,
            next_child_document_load_id: 0,
            next_child_classic_script_load_id: 0,
            pending_child_document_navigations: HashMap::new(),
            document_resource_loaders: DocumentResourceLoaderRegistry::with_response_link_sender(
                resource_completion_tx.clone(),
            ),
            web_storage_store: web_storage.local_storage(),
            web_storage_areas: HashMap::new(),
            session_storage_store: web_storage.session_storage(),
            storage_event_recipients: HashMap::new(),
            indexed_db_manager: None,
            storage_bucket_store,
            stored_document_start_scripts: Vec::new(),
            stored_runtime_bindings: Vec::new(),
            app_manifest_cache: Default::default(),
            extra_http_headers: Default::default(),
            permission_overrides: Vec::new(),
            idle_override: None,
            close_watcher_managers: HashMap::new(),
            user_activations: HashMap::new(),
            current_input_event: None,
            webdriver_bidi_file_prompt_handler_stack: Vec::new(),
            document_activity: moli_page_types::DocumentActivity::default(),
            initial_empty_main_document: false,
            subframe_loading_disabled_documents: Rc::default(),
            disconnecting_frame_roots: Vec::new(),
            wpt_extensions_enabled: false,
            network_offline: false,
            navigator_overrides: moli_page_types::NavigatorOverrides {
                #[cfg(feature = "molio")]
                max_touch_points: browser_context_runtime.native_max_touch_points(),
                ..Default::default()
            },
            geolocation_objects: Vec::new(),
            blocked_url_patterns: Vec::new(),
            service_worker_client_id,
            service_worker_control: None,
            pending_service_worker_registrations: Default::default(),
            pending_service_worker_unregisters: Default::default(),
            pending_service_worker_ready: Default::default(),
            service_worker_window_environments: HashMap::new(),
            service_worker_client_message_queues: HashMap::new(),
            service_worker_popup_clients: HashMap::new(),
            pending_service_worker_clients_open_window_popups: HashMap::new(),
            pending_window_messages: VecDeque::new(),
            next_window_message_task_id:
                crate::page_task_queue::RendererPageWindowMessageTaskId::from_raw(1),
            indexed_db_context_tasks: IndexedDbContextState::default(),
            window_execution_contexts: HashMap::new(),
            window_xhr_lifecycle_observers: HashMap::new(),
            history_update_limits: Default::default(),
            current_window_message_source: None,
            pending_active_child_window_restore: None,
            pending_active_lightweight_popup_restore: None,
            pending_child_subresource_request_scope_pop: false,
            pending_text_control_change_commit: None,
            file_reading_tasks: super::file_reading_tasks::FileReadingState::default(),
            misc_platform_api_tasks:
                super::misc_platform_api_tasks::MiscPlatformApiTaskState::default(),
            intersection_observer_tasks: None,
            font_loading_tasks: Default::default(),
            device_sensor_tasks: super::device_sensor_tasks::DeviceSensorTaskState::default(),
            canvas_blob_serialization_tasks:
                super::canvas_blob_serialization_tasks::CanvasBlobSerializationTaskState::default(),
            file_entry_file_callbacks:
                super::file_entry_file_callbacks::FileEntryFileCallbackState::default(),
            script_preparation_errors:
                super::script_preparation_errors::ScriptPreparationErrorState::default(),
            object_resource_selections:
                super::object_resource_selections::ObjectResourceSelectionState::default(),
            pending_selectedcontent_updates: HashSet::new(),
            user_interaction_tasks:
                super::user_interaction_tasks::UserInteractionTaskState::default(),
            pending_image_load_events: HashMap::new(),
            next_image_load_event_id: 1,
            current_image_requests: HashMap::new(),
            responsive_images: IndexMap::new(),
            pending_media_load_sequences: HashMap::new(),
            deferred_media_loads: HashMap::new(),
            #[cfg(all(
                feature = "media-ext",
                any(target_os = "linux", target_os = "macos"),
                target_pointer_width = "64"
            ))]
            video_playbacks: HashMap::new(),
            #[cfg(all(
                feature = "media-ext",
                any(target_os = "linux", target_os = "macos"),
                target_pointer_width = "64"
            ))]
            media_source_urls: HashMap::new(),
            next_media_load_sequence_id: 1,
            pending_text_track_load_sequences: HashMap::new(),
            next_text_track_load_sequence_id: 1,
            pending_media_text_track_gates: HashMap::new(),
            pointers: HashMap::new(),
            synthetic_clicks_in_progress: HashSet::new(),
            #[cfg(feature = "devtools")]
            mouse_input: mouse_click::MouseInputState::default(),
            #[cfg(feature = "devtools")]
            touch_tap: None,
            #[cfg(feature = "devtools")]
            wheel_scroll_targets: RefCell::default(),
            lazy_media_load_candidates: HashSet::new(),
            canvas_resources: super::canvas_resources::CanvasResourceStore::new(
                visual_resource_generation.clone(),
            ),
            svg_use_resources: Default::default(),
            image_resources: super::image_resources::ImageResourceStore::new(
                visual_resource_generation,
            ),
            next_image_decode_id: 1,
            input_images: Default::default(),
            pending_image_decode_requests: HashMap::new(),
            crash_reports: HashMap::new(),
            retired_image_decode_requests: HashMap::new(),
            resource_timing_buffers: SharedResourceTimingBufferRegistry::new(),
            pending_font_face_loads: HashMap::new(),
            next_bitmap_task_id: crate::page_task_queue::RendererPageBitmapTaskId::first(),
            next_web_locks_task_id: crate::page_task_queue::RendererPageWebLocksTaskId::first(),
            web_locks_clients: Default::default(),
            next_webcrypto_task_id: crate::page_task_queue::RendererPageWebCryptoTaskId::first(),
            #[cfg(feature = "audio-ext")]
            window_audio: HashMap::new(),
            pending_bitmap_tasks: HashMap::new(),
            pending_webcrypto_tasks: HashMap::new(),
            storage_task_state: None,
            history_queue: HistoryQueueState::default(),
            popup_nested_histories: HashMap::new(),
            claimed_child_histories: HashMap::new(),
            rendering: Box::default(),
            rendering_updates: super::rendering_updates::RenderingUpdateState::default(),
            animation_service: crate::native_bridge::animation::state::AnimationService::default(),
            expect_links: super::render_blocking_expect::ExpectLinkState::default(),
            svg_smil: RefCell::new(super::svg_smil::SvgSmilState::default()),
            scroll_observable_effect_batch:
                super::interaction_batch::ScrollObservableEffectBatchState::default(),
            view_transition_updates:
                super::view_transition_updates::ViewTransitionUpdateState::default(),
            media_element_events: super::media_element_events::MediaElementEventState::default(),
            media_playback: super::media_playback::MediaPlaybackState::default(),
            video_frame_callbacks: super::video_frame_callbacks::VideoFrameCallbackState::default(),
            webrtc_tasks: super::webrtc_tasks::WebRtcTaskState::default(),
            webtransport_tasks: super::webtransport_tasks::WebTransportTaskState::default(),
            element_toggle_events: super::element_toggle_events::ElementToggleEventState::default(),
            form_navigations: super::form_navigations::FormNavigationState::default(),
            child_document_script_ready_tasks:
                super::document_script_ready_inputs::ChildDocumentScriptReadyTaskLedger::default(),
            pending_child_external_classic_document_scripts: HashMap::new(),
            pending_child_modulepreload_work_awaiting_realm: VecDeque::new(),
            pending_child_parser_preloads: Vec::new(),
            pending_document_resource_timings: Vec::new(),
            child_meta_refresh_navigations: HashMap::new(),
            disconnected_shadow_roots: HashSet::new(),
            live_stylesheets: crate::live_stylesheet::LiveStylesheetRegistry::default(),
            style_engine: MoliStyleEngine::new_with_author_styles_disabled(
                runtime.author_styles_disabled(),
            ),
            css_module_preloads_by_url: HashMap::new(),
            css_module_failed_urls: HashSet::new(),
            document_popovers: HashMap::new(),
            popover_focus_restore_targets: HashMap::new(),
            pending_slotchange_slots: Vec::new(),
            deferred_slotchange_slots: Vec::new(),
            slotchange_flush_scheduled: false,
            mutation_observer_delivery_depth: 0,
            #[cfg(test)]
            pending_child_frame_tree_events: Vec::new(),
            #[cfg(test)]
            completed_child_browsing_context_loads: Vec::new(),
            #[cfg(test)]
            completed_child_document_networks: Vec::new(),
            active_child_subresource_request_scopes: Vec::new(),
            event_callbacks: Default::default(),
            active_window_error_report_owners: HashSet::new(),
            browser_context_runtime,
            window_identity,
            page_script_environment: None,
            top_level_navigation_handoff_tx,
            service_worker_task_tx,
            message_port_registry,
            message_port_wrappers: HashMap::new(),
            broadcast_channel_registry,
            shared_worker_client_owner_id,
            child_shared_worker_client_owner_ids: HashMap::new(),
            shared_worker_clients: SharedWorkerClientEndpointOwner::default(),
            top_level_storage_key,
            web_storage_opaque_context_nonce: None,
            child_web_storage_opaque_context_nonces: HashMap::new(),
            broadcast_channel_wrappers: HashMap::new(),
            form_past_named_items: HashMap::new(),
            constructing_form_data_forms: Vec::new(),
            active_form_submission_forms: Vec::new(),
            active_dialog_request_closes: HashSet::new(),
            pending_form_submission_child_targets: HashMap::new(),
            active_image_submitter_coordinate: None,
            current_inline_script_stack: Vec::new(),
            compiled_string_provenance: Vec::new(),
            active_runtime_command_cause: None,
            active_inspector_dispatch: false,
            pending_top_level_navigation: None,
            deferred_page_swaps: HashMap::new(),
            #[cfg(test)]
            recorded_top_level_history_traversal: None,
            top_level_navigation_history: Default::default(),
            pending_history_inputs: None,
            ordinary_page_turn_navigation_handoff_active: false,
            next_navigation_attempt_id: 1,
            active_navigation_attempts: HashMap::new(),
            navigation_lifecycle_trace: VecDeque::new(),
            command_turn_output: None,
            runtime_binding_execution_context_owners: HashMap::new(),
            window_execution_context_realms: Default::default(),
            document_global_csp_contexts: Default::default(),
            #[cfg(test)]
            pending_runtime_binding_calls: Vec::new(),
            next_runtime_observable_context_token: super::RuntimeObservableContextToken::first(),
            pending_runtime_observable_console_source_events: Vec::new(),
            #[cfg(test)]
            pending_file_chooser_activations: Vec::new(),
            #[cfg(test)]
            pending_download_activations: Vec::new(),
            #[cfg(test)]
            pending_popup_activations: Vec::new(),
            next_lightweight_popup_local_window_id: 1,
            next_lightweight_popup_document_id: 1,
            next_lightweight_popup_document_load_id: 0,
            next_lightweight_popup_classic_script_load_id: 0,
            lightweight_popup_browsing_contexts: HashMap::new(),
            lightweight_popup_document_handles: HashMap::new(),
            lightweight_popup_document_origins: HashMap::new(),
            pending_lightweight_popup_document_loads: HashMap::new(),
            pending_lightweight_popup_classic_script_loads: HashMap::new(),
            completed_popup_javascript_url_parsers: Vec::new(),
            #[cfg(test)]
            pending_javascript_dialogs: Vec::new(),
            javascript_dialog_runtime,
            next_javascript_dialog_id: 1,
            resource_network_output: Default::default(),
            focused_window: PendingWindowMessageEndpoint::TopWindow,
            focused_window_notified: true,
            document_focus_changes: HashMap::new(),
            window_focus_history: HashMap::new(),
            focused_viewport_document: None,
            page_network_policy,
            active_subresource_requests: 0,
            pending_subresource_fetches: HashMap::new(),
            pending_window_request_aborts: HashMap::new(),
            pending_subresource_auths: HashMap::new(),
            pending_subresource_responses: HashMap::new(),
            pending_websocket_responses: HashMap::new(),
            #[cfg(test)]
            pending_subresource_fetch_infos: Vec::new(),
            running_subresource_fetches: HashMap::new(),
            streaming_subresource_fetches: HashMap::new(),
            #[cfg(test)]
            pending_subresource_continue_events: Vec::new(),
            pending_network_body_sources: HashMap::new(),
            pending_network_body_clones: HashMap::new(),
            page_task_capabilities: std::cell::OnceCell::new(),
            resource_completion_tx,
            next_worker_id: 1,
            workers: HashMap::new(),
            next_websocket_id: 1,
            websockets: HashMap::new(),
            page_context_cancel_rx,
            layout_metric_trace: RefCell::default(),
            layout_rect_cache: RefCell::default(),
            layout_flow_top_cache: RefCell::default(),
            layout_mock_rendered_element_cache: RefCell::default(),
            layout_preceding_flow_count_cache: RefCell::default(),
            layout_flow_prefix_cursor_cache: RefCell::default(),
            #[cfg(test)]
            layout_flow_subtree_node_visits: Cell::new(0),
            #[cfg(test)]
            style_world_update_materializations: Cell::new(0),
            #[cfg(test)]
            style_world_full_snapshots: Cell::new(0),
            #[cfg(test)]
            style_world_document_scope_materializations: Cell::new(0),
            #[cfg(test)]
            style_world_shadow_scope_materializations: Cell::new(0),
            #[cfg(test)]
            style_observation_environment_resolutions: Cell::new(0),
        };
        let document = host.document_handle();
        runtime.bind_main_document_media(host.style_engine.document_media(document));
        host.initialize_style_element_sources_for_document(document);
        host
    }

    pub(crate) fn set_root_document_lifecycle(
        &mut self,
        lifecycle: RendererDocumentLifecycleJournalHandle,
    ) {
        self.root_document_lifecycle = Some(lifecycle);
    }

    /// Returns the exact root Document that owns Page-scoped protocol
    /// handoffs produced by this host.
    ///
    /// Production PageVm instances and ordinary standalone integration
    /// fixtures install a journal before JavaScript can produce browser-owner
    /// work. Only tests that explicitly exercise the no-Page fallback omit it.
    pub(crate) fn root_document_lifecycle_identity(
        &self,
    ) -> Option<crate::runtime::RendererDocumentLifecycleIdentity> {
        self.root_document_lifecycle
            .as_ref()
            .map(RendererDocumentLifecycleJournalHandle::identity)
    }

    pub(super) fn foreign_document_replacement_action_snapshot(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
    ) -> Option<crate::runtime::DocumentReplacementLifecycleActionSnapshot> {
        let lifecycle = self.root_document_lifecycle.as_ref()?;
        let entry_context = scope.get_entered_or_microtask_context();
        let entry_host = crate::util::context_host_ptr_from_context_slot(entry_context)?;
        if std::ptr::eq(entry_host, self) {
            return None;
        }
        Some(
            lifecycle.document_replacement_action_snapshot(
                self.document_replacement_parser_is_blocked(),
            ),
        )
    }

    pub(super) fn publish_foreign_document_replacement_action(
        &self,
        before: Option<crate::runtime::DocumentReplacementLifecycleActionSnapshot>,
    ) {
        if let Some(before) = before
            && let Some(lifecycle) = &self.root_document_lifecycle
        {
            lifecycle.publish_foreign_document_replacement_action(
                before,
                self.document_replacement_parser_is_blocked(),
            );
        }
    }

    pub(crate) fn root_document_open_is_javascript_navigation(&self) -> bool {
        self.root_document_lifecycle
            .as_ref()
            .is_some_and(|lifecycle| {
                lifecycle.next_document_open_start_reason()
                    == RendererLifecycleStartReason::JavascriptDocumentReplacement
            })
    }

    pub(crate) fn open_root_document(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        javascript_navigation: bool,
    ) {
        let (owner, descendant_count_before, document, foreign_action) = {
            let host = unsafe { &*host_ptr };
            (
                host.current_main_document_task_owner(),
                host.child_browsing_contexts.len(),
                host.document_handle(),
                host.foreign_document_replacement_action_snapshot(scope),
            )
        };
        Self::drop_child_browsing_context_subtree_with_window_realm(scope, host_ptr, document);
        if unsafe { &*host_ptr }.current_main_document_task_owner() == owner {
            unsafe { &mut *host_ptr }.commit_root_document_open(
                scope,
                descendant_count_before,
                javascript_navigation,
            );
            unsafe { &*host_ptr }.publish_foreign_document_replacement_action(foreign_action);
        }
    }

    fn commit_root_document_open(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        descendant_count_before: usize,
        javascript_navigation: bool,
    ) {
        let window = scope.get_current_context().global(scope);
        let history = if javascript_navigation {
            let source =
                NavigationSourceDocument::from_initial_empty(self.main_document_is_initial_empty());
            capture_navigation_entry_seed_for_holder(scope, window).map(|mut history| {
                replace_navigation_entry_seed_for_javascript_url(&mut history, source);
                history
            })
        } else {
            None
        };
        let retired_document_handle = self.document_handle();
        // document.open() replaces the tree but keeps the Window's viewport
        // and pending scroll events. Only its offset survives the layout reset.
        let viewport_offset = self
            .layout_policy()
            .is_realtime()
            .then(|| self.scroll_position(retired_document_handle));
        self.clear_document_expect_links(retired_document_handle);
        let retired_image_event_count =
            self.retire_image_state_for_document(retired_document_handle);
        let released_media_load_delay_count =
            self.release_media_load_delays_for_document(retired_document_handle);
        let retired_text_track_load_count =
            self.cancel_pending_text_track_loads_for_document(retired_document_handle);
        let retired_stylesheet_subresource_count = self
            .current_main_document_task_owner()
            .map(|owner| self.cancel_document_visual_subresource_fetches(owner))
            .unwrap_or_default();
        {
            let runtime: &mut DocumentRuntime = self;
            runtime.open_document();
        }
        self.sync_document_readiness_promises(scope, retired_document_handle);
        crate::observer_runtime::discard_realtime_resize_observer_document_boxes(
            self,
            retired_document_handle,
        );
        let retired_descendant_count =
            descendant_count_before.saturating_sub(self.child_browsing_contexts.len());
        let document_handle = self.document_handle();
        let document_url = self.document_url().clone();
        let document_base_url = self.document_base_url_for_handle(document_handle);
        let transition = if javascript_navigation {
            self.initial_empty_main_document = false;
            self.frame_owner_store
                .replace_main_document_for_javascript_url(
                    document_handle,
                    document_url,
                    document_base_url,
                )
        } else {
            self.frame_owner_store.replace_main_document(
                document_handle,
                document_url,
                document_base_url,
            )
        }
        .expect("main document owner must exist before document.open() replacement");
        {
            let runtime: &mut DocumentRuntime = self;
            let main_runtime_route_bound =
                runtime.commit_main_document_open(transition.current_owner());
            assert_eq!(
                main_runtime_route_bound,
                runtime.has_main_document_runtime_route(),
                "document.open() must replace every main Document task capability"
            );
        }
        self.dom_agent_state
            .reset_for_document_replacement(transition.current_owner().document_id);
        self.dom_agent_state
            .sync_mutation_recording_interest(self.dom_host());
        self.replace_main_document_resource_loader(transition);
        let rebound_meta_refresh = {
            let runtime: &mut DocumentRuntime = self;
            runtime.rebind_top_level_meta_refresh_after_document_open(transition.current_owner())
        };
        if let Some(scheduled) = rebound_meta_refresh {
            let owner = scheduled.owner;
            let url = scheduled.navigation.url.clone();
            let delay_ms = scheduled.navigation.delay_ms;
            let (task, ready_at) = scheduled.into_internal_loading_task();
            tracing::debug!(
                ?owner,
                %url,
                delay_ms,
                ?ready_at,
                "rebound active top-level meta refresh across document.open()"
            );
            if self
                .page_internal_loading_sender()
                .schedule_at(task, ready_at)
                .is_err()
            {
                tracing::debug!("dropped rebound meta refresh because its Page source closed");
            }
        }
        #[cfg(feature = "devtools")]
        self.retire_wheel_scroll_targets(WindowDocumentOwner::Frame(transition.retired_owner()));
        let runtime_binding_transition = self.rebind_runtime_binding_document_owner(
            transition.retired_owner(),
            transition.current_owner(),
        );
        self.rebind_rendering_document_after_open(
            self.document_handle(),
            transition.retired_owner(),
            transition.current_owner(),
            OwnerDispatchScope::Top,
        );
        let image_decode_retirement =
            self.retire_image_decode_requests_for_document_owner(scope, transition.retired_owner());
        self.retire_web_mcp_document(WindowDocumentOwner::Frame(transition.retired_owner()));
        self.rebind_service_worker_document_after_open(
            super::OwnerDispatchScope::Top,
            transition.retired_owner(),
            transition.current_owner(),
            self.document_url().clone(),
        );
        tracing::debug!(
            retired_owner = ?transition.retired_owner(),
            current_owner = ?transition.current_owner(),
            retired_descendant_count,
            retired_image_event_count,
            released_media_load_delay_count,
            retired_text_track_load_count,
            retired_stylesheet_subresource_count,
            retired_runtime_binding_context_count = runtime_binding_transition
                .retired_execution_context_count(),
            rebound_runtime_binding_context_count = runtime_binding_transition
                .rebound_execution_context_count(),
            queued_image_decode_rejection_count = image_decode_retirement.queued_count(),
            rejected_image_decode_count = image_decode_retirement.rejected_count(),
            dropped_image_decode_context_count = image_decode_retirement.dropped_context_count(),
            "applied main document replacement owner transaction"
        );
        self.style_engine
            .clear_for_document_replacement(document_handle);
        if let Some((left, top)) = viewport_offset {
            // Retire services before author code can measure the rewritten
            // document. The deferred ScriptVm journal must not later erase a
            // new layout already published by a getter or this frame's body.
            self.reset_document_layout_state();
            self.set_scroll_position(document_handle, left, top);
        }
        if let Some(lifecycle) = &self.root_document_lifecycle {
            lifecycle.did_open_document();
        }
        if let Some(history) = history {
            install_navigation_bootstrap_entry_for_holder(scope, window, &history);
            publish_top_level_navigation_history(scope, window);
        }
        let context = self.native_interception_context();
        let runtime: &mut DocumentRuntime = self;
        runtime.bind_resource_interception_context(context);
    }

    pub(crate) fn install_page_task_capabilities(
        &mut self,
        capabilities: super::PageScriptHostTaskCapabilities,
    ) {
        self.frame_owner_store
            .install_document_completion_route(capabilities.dom_manipulation().clone());
        assert!(
            self.page_task_capabilities.set(capabilities).is_ok(),
            "PageVm must install its complete Page task capability set exactly once"
        );
        self.initialize_realtime_document_fonts();
        self.request_realtime_rendering_opportunity();
        self.refresh_storage_event_recipients();
    }

    pub(crate) fn has_page_task_capabilities(&self) -> bool {
        self.page_task_capabilities.get().is_some()
    }

    pub(crate) fn page_websocket_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageWebSocketSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before opening a WebSocket",
            )
            .websocket()
    }

    pub(crate) fn page_modulepreload_start_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageModulepreloadStartSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before child modulepreload discovery",
            )
            .modulepreload_start()
    }

    pub(crate) fn page_child_module_dependency_fetch_start_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageChildModuleDependencyFetchStartSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before child module dependency discovery",
            )
            .child_module_dependency_fetch_start()
    }

    pub(crate) fn page_child_module_script_terminal_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageChildModuleScriptTerminalSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before child module terminal routing",
            )
            .child_module_script_terminal()
    }

    pub(crate) fn page_dynamic_import_owner_action_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageDynamicImportOwnerActionSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before child dynamic-import work",
            )
            .dynamic_import_owner_action()
    }

    pub(crate) fn page_dom_manipulation_sender(
        &self,
    ) -> Option<&crate::page_task_queue::RendererPageDomManipulationSender> {
        self.page_task_capabilities
            .get()
            .map(|capabilities| capabilities.dom_manipulation())
    }

    pub(crate) fn page_broadcast_channel_delivery_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageBroadcastChannelDeliverySender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before script execution",
            )
            .dom_manipulation()
            .broadcast_channel_delivery()
    }

    pub(crate) fn page_storage_event_delivery_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageStorageEventDeliverySender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before Web Storage mutation",
            )
            .dom_manipulation()
            .storage_event_delivery()
    }

    pub(crate) fn page_hash_change_delivery_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageHashChangeDeliverySender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before fragment navigation",
            )
            .dom_manipulation()
            .hash_change_delivery()
    }

    pub(crate) fn page_popup_document_lifecycle_sender(
        &self,
    ) -> crate::page_task_queue::RendererPagePopupDocumentLifecycleSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before popup load admission",
            )
            .dom_manipulation()
            .popup_document_lifecycle()
    }

    pub(crate) fn page_popup_close_sender(
        &self,
    ) -> crate::page_task_queue::RendererPagePopupCloseSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before popup close admission",
            )
            .dom_manipulation()
            .popup_close()
    }

    pub(crate) fn html_fragment_script_task_sender(
        &self,
    ) -> Option<&crate::page_task_queue::RendererPageDomManipulationSender> {
        Some(self.page_task_capabilities.get()?.dom_manipulation())
    }

    pub(crate) fn page_file_entry_file_callback_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageFileEntryFileCallbackSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before FileSystemFileEntry.file callback admission",
            )
            .dom_manipulation()
            .file_entry_file_callback()
    }

    pub(crate) fn page_script_preparation_error_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageScriptPreparationErrorSender {
        self.page_task_capabilities
            .get()
            .expect("a live Page Window must install its task capabilities before script preparation error admission")
            .dom_manipulation()
            .script_preparation_error()
    }

    pub(crate) fn page_object_resource_selection_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageObjectResourceSelectionSender {
        self.page_task_capabilities
            .get()
            .expect("a live Page Window must install its task capabilities before object resource selection admission")
            .dom_manipulation()
            .object_resource_selection()
    }

    pub(crate) fn page_main_document_lifecycle_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageMainDocumentLifecycleSender {
        self.page_task_capabilities
            .get()
            .expect("a live Page Window must install its lifecycle task capability")
            .dom_manipulation()
            .main_document_lifecycle()
    }

    pub(crate) fn page_file_reading_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageFileReadingSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before FileSystemDirectoryReader.readEntries admission",
            )
            .file_reading()
            .clone()
    }

    pub(crate) fn page_misc_platform_api_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageMiscPlatformApiSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before miscellaneous-platform callback admission",
            )
            .misc_platform_api()
            .clone()
    }
    pub(crate) fn page_font_loading_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageFontLoadingSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before font-loading callback admission",
            )
            .font_loading()
            .clone()
    }
    pub(crate) fn page_device_sensor_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageDeviceSensorSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before device motion and orientation callback admission",
            )
            .device_sensor()
            .clone()
    }
    pub(crate) fn page_canvas_blob_serialization_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageCanvasBlobSerializationSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before canvas blob serialization callback admission",
            )
            .canvas_blob_serialization()
            .clone()
    }

    pub(crate) fn page_intersection_observer_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageIntersectionObserverSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before miscellaneous-platform callback admission",
            )
            .intersection_observer()
            .clone()
    }

    pub(crate) fn page_view_transition_update_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageViewTransitionUpdateSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before queuing a view-transition update callback",
            )
            .dom_manipulation()
            .view_transition_update()
    }

    pub(crate) fn page_element_toggle_event_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageElementToggleEventSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before queuing an element toggle event",
            )
            .dom_manipulation()
            .element_toggle_event()
    }

    pub(crate) fn page_image_load_event_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageImageLoadEventSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before queuing an image load event",
            )
            .dom_manipulation()
            .image_load_event()
    }

    pub(crate) fn page_form_navigation_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageFormNavigationSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before queuing planned form navigation work",
            )
            .dom_manipulation()
            .form_navigation()
    }

    pub(crate) fn page_text_track_load_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageTextTrackLoadSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before queuing text-track load work",
            )
            .text_track_load()
            .clone()
    }

    pub(crate) fn page_user_interaction_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageUserInteractionSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before queuing a user-interaction task",
            )
            .user_interaction()
            .clone()
    }

    pub(crate) fn page_history_traversal_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageHistoryTraversalSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before history traversal",
            )
            .navigation_and_traversal()
            .history_traversal()
    }

    pub(crate) fn page_child_navigation_commit_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageChildNavigationCommitSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before child navigation admission",
            )
            .navigation_and_traversal()
            .child_navigation_commit()
    }

    pub(crate) fn page_navigation_api_task_sender(
        &self,
    ) -> crate::page_task_queue::RendererPageNavigationApiTaskSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before Navigation API task admission",
            )
            .navigation_and_traversal()
            .navigation_api_task()
    }

    pub(crate) fn page_rendering_update_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageRenderingUpdateSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before rendering-update admission",
            )
            .rendering_update()
    }

    pub(crate) fn page_media_element_event_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageMediaElementEventSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before media-element event admission",
            )
            .media_element_event()
    }

    pub(crate) fn page_dedicated_worker_client_event_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageDedicatedWorkerClientEventSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before Worker construction",
            )
            .dedicated_worker_client_event()
    }

    pub(crate) fn page_shared_worker_client_event_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageSharedWorkerClientEventSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before SharedWorker construction",
            )
            .shared_worker_client_event()
    }

    pub(crate) fn page_worker_host_bridge_event_sender(
        &self,
    ) -> &crate::page_task_queue::RendererWorkerHostBridgeEventSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before Worker construction",
            )
            .worker_host_bridge()
    }

    pub(crate) fn page_bitmap_task_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageBitmapTaskSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before Bitmap registration",
            )
            .bitmap_task()
    }
    pub(crate) fn page_web_locks_task_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageWebLocksTaskSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before WebLocks registration",
            )
            .web_locks_task()
    }
    pub(crate) fn page_webcrypto_task_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageWebCryptoTaskSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before WebCrypto registration",
            )
            .webcrypto_task()
    }

    pub(crate) fn page_indexed_db_task_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageIndexedDbTaskSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before IndexedDB task registration",
            )
            .indexed_db_task()
    }

    pub(crate) fn page_storage_task_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageStorageTaskSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before OPFS task registration",
            )
            .storage_task()
    }

    pub(crate) fn page_internal_loading_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageInternalLoadingSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before internal-loading work",
            )
            .internal_loading()
    }

    pub(crate) fn page_child_modulepreload_event_action_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageChildModulepreloadEventActionSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before child modulepreload event routing",
            )
            .child_modulepreload_event_action()
    }

    pub(crate) fn page_child_frame_task_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageChildFrameTaskSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before child realm materialization",
            )
            .child_frame_task()
    }

    pub(crate) fn page_module_reaction_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageModuleReactionSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before module evaluation",
            )
            .module_reaction()
    }

    /// Readmit a queued child-realm request after an exact child owner is
    /// retired. Bootstrap unwind can run before Page capabilities are
    /// installed, when no typed request could have been accepted.
    pub(super) fn signal_page_child_realm_materialization_reconsideration_if_installed(&self) {
        let Some(capabilities) = self.page_task_capabilities.get() else {
            return;
        };
        capabilities.child_frame_task().signal_reconsideration();
    }

    /// Readmits already-queued IndexedDB work after a realm retirement when
    /// this host reached the Page-owned task bootstrap boundary.
    ///
    /// Teardown can also run while Page bootstrap is unwinding, before the
    /// atomic capability bundle is installed. In that state no stable Page
    /// IndexedDB route could have accepted work, so there is nothing to
    /// readmit. New IndexedDB work continues to use
    /// [`Self::page_indexed_db_task_sender`] and therefore cannot silently
    /// bypass the required capability or fall back to a legacy queue.
    pub(super) fn signal_page_indexed_db_task_reconsideration_if_installed(&self) {
        let Some(capabilities) = self.page_task_capabilities.get() else {
            return;
        };
        capabilities.indexed_db_task().signal_reconsideration();
    }

    pub(crate) fn page_window_message_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageWindowMessageSender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before script execution",
            )
            .window_message()
    }

    pub(crate) fn page_message_port_delivery_sender(
        &self,
    ) -> &crate::page_task_queue::RendererPageMessagePortDeliverySender {
        self.page_task_capabilities
            .get()
            .expect(
                "a live Page Window must install its complete Page task capabilities before script execution",
            )
            .message_port_delivery()
    }

    pub(crate) fn has_explicit_custom_element_registry_associations(&self) -> bool {
        !self.custom_element_registry_associations.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn bridge_ref_count_for_test(&self) -> usize {
        self.bridge_ref_count.get()
    }

    #[cfg(test)]
    pub(crate) fn custom_element_registry_association_count_for_test(&self) -> usize {
        self.custom_element_registry_associations.len()
    }

    #[cfg(test)]
    pub(crate) fn scoped_custom_element_registry_wrapper_count_for_test(&self) -> usize {
        self.scoped_custom_element_registry_wrappers.len()
    }

    #[cfg(test)]
    pub(crate) fn scoped_custom_elements_store_count_for_test(&self) -> usize {
        self.scoped_custom_elements.len()
    }

    #[cfg(test)]
    pub(crate) fn set_next_scoped_custom_element_registry_id_for_test(&mut self, id: u32) {
        self.next_scoped_custom_elements_registry_id = id;
    }

    #[cfg(test)]
    pub(crate) fn remove_scoped_custom_element_registry_wrapper_for_test(&mut self, id: u32) {
        self.scoped_custom_element_registry_wrappers.remove(&id);
    }

    #[cfg(test)]
    pub(crate) fn compact_scoped_custom_element_registry_wrappers_for_test(&mut self) {
        self.compact_scoped_custom_element_registry_wrappers();
    }

    fn queue_page_module_reaction(&self, event: RendererPageModuleReactionEvent) {
        if self.page_module_reaction_sender().send(event).is_err() {
            tracing::debug!("discarded module reaction after its stable Page route closed");
        }
    }

    pub(crate) fn queue_document_module_script_evaluation_fulfilled(
        &mut self,
        document_owner: FrameDocumentTaskOwner,
        reaction_id: u64,
    ) {
        self.queue_page_module_reaction(
            RendererPageModuleReactionEvent::DocumentModuleScriptEvaluationFulfilled {
                document_owner,
                reaction_id,
            },
        );
    }

    pub(crate) fn queue_document_module_script_evaluation_rejected(
        &mut self,
        document_owner: FrameDocumentTaskOwner,
        reaction_id: u64,
        reason: String,
        error_value: Option<crate::types::ScriptErrorValue>,
    ) {
        self.queue_page_module_reaction(
            RendererPageModuleReactionEvent::DocumentModuleScriptEvaluationRejected {
                document_owner,
                reaction_id,
                reason,
                error_value,
            },
        );
    }

    pub(crate) fn queue_child_parser_module_script_evaluation_fulfilled(
        &mut self,
        document_owner: FrameDocumentTaskOwner,
        realm_id: crate::frame_owner_model::FrameRealmId,
        reaction_id: u64,
    ) {
        self.queue_page_module_reaction(
            RendererPageModuleReactionEvent::ChildParserModuleEvaluationFulfilled {
                document_owner,
                realm_id,
                reaction_id,
            },
        );
    }

    pub(crate) fn queue_child_parser_module_script_evaluation_rejected(
        &mut self,
        document_owner: FrameDocumentTaskOwner,
        realm_id: crate::frame_owner_model::FrameRealmId,
        reaction_id: u64,
        reason: String,
        error_value: Option<crate::types::ScriptErrorValue>,
    ) {
        self.queue_page_module_reaction(
            RendererPageModuleReactionEvent::ChildParserModuleEvaluationRejected {
                document_owner,
                realm_id,
                reaction_id,
                reason,
                error_value,
            },
        );
    }

    pub(crate) fn queue_native_dynamic_module_evaluation_fulfilled(&mut self, reaction_id: u64) {
        let import_owner = unsafe { &*self.document_runtime }
            .native_dynamic_module_evaluation_reaction_owner(reaction_id);
        let Some(import_owner) = import_owner else {
            tracing::debug!(
                reaction_id,
                "ignored dynamic module fulfillment without a pending execution-context reaction"
            );
            return;
        };
        self.queue_page_module_reaction(
            RendererPageModuleReactionEvent::DynamicModuleEvaluationFulfilled {
                import_owner,
                reaction_id,
            },
        );
    }

    pub(crate) fn queue_native_dynamic_module_evaluation_rejected(
        &mut self,
        reaction_id: u64,
        reason: v8::Global<v8::Value>,
    ) {
        let import_owner = unsafe { &*self.document_runtime }
            .native_dynamic_module_evaluation_reaction_owner(reaction_id);
        let Some(import_owner) = import_owner else {
            tracing::debug!(
                reaction_id,
                "ignored dynamic module rejection without a pending execution-context reaction"
            );
            return;
        };
        self.queue_page_module_reaction(
            RendererPageModuleReactionEvent::DynamicModuleEvaluationRejected {
                import_owner,
                reaction_id,
                reason,
            },
        );
    }

    #[cfg(test)]
    pub(crate) fn queue_native_dynamic_module_evaluation_fulfilled_for_owner_for_test(
        &mut self,
        import_owner: crate::module_runtime::DynamicModuleImportOwner,
        reaction_id: u64,
    ) {
        self.queue_page_module_reaction(
            RendererPageModuleReactionEvent::DynamicModuleEvaluationFulfilled {
                import_owner,
                reaction_id,
            },
        );
    }

    pub(crate) fn native_bridge_mut(&mut self) -> &mut NativeDomBridge {
        &mut self.bridge
    }

    pub(crate) fn native_bridge(&self) -> &NativeDomBridge {
        &self.bridge
    }

    pub(crate) fn retire_web_mcp_document(
        &mut self,
        owner: crate::native_bridge::WindowDocumentOwner,
    ) {
        let events = self.bridge.web_mcp.retire_document(owner);
        for event in events {
            crate::context_bootstrap::web_mcp::emit_protocol_event(self, event);
        }
    }

    pub(crate) fn create_text_node_from_utf16_units(
        &mut self,
        document: Option<DomHandle>,
        value: U16String,
    ) -> DomHandle {
        let value = moli_dom::native::DomStringValue::from_utf16(value.as_slice());
        match document {
            Some(document) => self.create_text_node_for_document(document, value),
            None => self.create_text_node(value),
        }
    }

    pub(crate) fn character_data_utf16_units(&self, handle: DomHandle) -> Option<Vec<u16>> {
        self.dom_host()
            .node(handle)?
            .character_data_value()
            .map(|value| value.utf16_units().into_owned())
    }

    pub(crate) fn set_character_data_utf16_units(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        units: &[u16],
    ) -> bool {
        self.set_character_data_utf16_units_with_options(scope, host_ptr, handle, units, false)
    }

    pub(crate) fn set_character_data_utf16_units_for_edit(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        units: &[u16],
    ) -> bool {
        self.set_character_data_utf16_units_with_options(scope, host_ptr, handle, units, true)
    }

    fn set_character_data_utf16_units_with_options(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        units: &[u16],
        force_mutation_record: bool,
    ) -> bool {
        let runtime: &mut DocumentRuntime = self;
        runtime.set_character_data_value(
            scope,
            host_ptr,
            handle,
            moli_dom::native::DomStringValue::from_utf16(units),
            force_mutation_record,
        )
    }

    pub(crate) fn push_current_inline_script(&mut self, handle: DomHandle) {
        self.current_inline_script_stack.push(handle);
    }

    pub(crate) fn pop_current_inline_script(&mut self, handle: DomHandle) {
        let popped = self.current_inline_script_stack.pop();
        debug_assert_eq!(popped, Some(handle));
    }

    pub(crate) fn current_inline_script_handle(&self) -> Option<DomHandle> {
        self.current_inline_script_stack.last().copied()
    }

    pub(crate) fn register_compiled_string_provenance(
        &mut self,
        provenance: &crate::script_provenance::CompiledStringProvenance,
    ) {
        if self
            .compiled_string_provenance
            .iter()
            .any(|entry| entry == provenance)
        {
            return;
        }
        self.compiled_string_provenance.push(provenance.clone());
    }

    pub(crate) fn script_base_url_for_compiled_string_resource(
        &self,
        script_url: &Url,
    ) -> Option<Url> {
        self.compiled_string_provenance
            .iter()
            .rev()
            .find(|entry| entry.source_url() == script_url && entry.module_base_url() != script_url)
            .map(|entry| entry.module_base_url().clone())
    }

    pub(crate) fn queue_slotchange_events(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        slots: &[DomHandle],
    ) {
        for &slot in slots {
            if self.pending_slotchange_slots.contains(&slot) {
                if self.mutation_observer_delivery_depth > 0
                    && !self.deferred_slotchange_slots.contains(&slot)
                {
                    self.deferred_slotchange_slots.push(slot);
                }
            } else {
                self.pending_slotchange_slots.push(slot);
            }
        }
        self.schedule_slotchange_flush(scope);
    }

    pub(crate) fn take_pending_slotchange_slots(&mut self) -> Vec<DomHandle> {
        self.slotchange_flush_scheduled = false;
        std::mem::take(&mut self.pending_slotchange_slots)
    }

    pub(crate) fn promote_deferred_slotchange_events(&mut self, scope: &mut v8::PinScope<'_, '_>) {
        for slot in std::mem::take(&mut self.deferred_slotchange_slots) {
            if !self.pending_slotchange_slots.contains(&slot) {
                self.pending_slotchange_slots.push(slot);
            }
        }
        self.schedule_slotchange_flush(scope);
    }

    fn schedule_slotchange_flush(&mut self, scope: &mut v8::PinScope<'_, '_>) {
        if self.slotchange_flush_scheduled || self.pending_slotchange_slots.is_empty() {
            return;
        }
        let Some(callback) = v8::Function::new(scope, slotchange_microtask_callback) else {
            return;
        };
        self.slotchange_flush_scheduled = true;
        crate::util::enqueue_host_microtask(scope, callback);
    }

    pub(crate) fn has_scheduled_mutation_delivery(&self) -> bool {
        self.observers.has_scheduled_mutation_delivery()
    }

    pub(crate) fn defer_slotchange_flush(&mut self, scope: &mut v8::PinScope<'_, '_>) {
        self.slotchange_flush_scheduled = false;
        self.schedule_slotchange_flush(scope);
    }

    pub(crate) fn begin_mutation_observer_delivery(&mut self) {
        self.mutation_observer_delivery_depth += 1;
    }

    pub(crate) fn end_mutation_observer_delivery(&mut self) {
        self.mutation_observer_delivery_depth =
            self.mutation_observer_delivery_depth.saturating_sub(1);
    }

    pub(crate) fn page_context_cancel_receiver(&self) -> RendererPageContextCancelReceiver {
        self.page_context_cancel_rx.clone()
    }

    pub(in crate::native_bridge) fn remember_form_past_named_item(
        &mut self,
        form_handle: DomHandle,
        key: String,
        item_handle: DomHandle,
    ) {
        self.form_past_named_items
            .insert((form_handle, key), item_handle);
    }

    pub(in crate::native_bridge) fn form_past_named_item(
        &self,
        form_handle: DomHandle,
        key: String,
    ) -> Option<DomHandle> {
        let item_handle = self
            .form_past_named_items
            .get(&(form_handle, key))
            .copied()?;
        self.dom_host()
            .form_control_elements(form_handle)
            .contains(&item_handle)
            .then_some(item_handle)
    }

    pub(in crate::native_bridge) fn replace_active_image_submitter_coordinate(
        &mut self,
        coordinate: Option<(DomHandle, u32, u32)>,
    ) -> Option<(DomHandle, u32, u32)> {
        std::mem::replace(&mut self.active_image_submitter_coordinate, coordinate)
    }

    pub(crate) fn active_image_submitter_coordinate(
        &self,
        handle: DomHandle,
    ) -> Option<(u32, u32)> {
        self.active_image_submitter_coordinate
            .filter(|(active_handle, _, _)| *active_handle == handle)
            .map(|(_, x, y)| (x, y))
    }

    pub(crate) fn take_text_control_change_commit(
        &mut self,
        handle: DomHandle,
    ) -> Option<moli_dom::native::DomStringValue> {
        if self
            .pending_text_control_change_commit
            .as_ref()
            .is_some_and(|commit| commit.handle == handle)
        {
            return self
                .pending_text_control_change_commit
                .take()
                .map(|commit| commit.committed_value);
        }
        None
    }

    pub(crate) fn mark_pending_selectedcontent_update(&mut self, select: DomHandle) -> bool {
        self.pending_selectedcontent_updates.insert(select)
    }

    pub(crate) fn take_pending_selectedcontent_update(&mut self, select: DomHandle) -> bool {
        self.pending_selectedcontent_updates.remove(&select)
    }

    pub(crate) fn pending_image_load_event(
        &self,
        handle: DomHandle,
    ) -> Option<super::PendingImageLoadEvent> {
        self.pending_image_load_events.get(&handle).cloned()
    }

    pub(crate) fn next_image_load_event_id(&mut self) -> super::ImageLoadEventId {
        let id = super::ImageLoadEventId::new(self.next_image_load_event_id);
        self.next_image_load_event_id = self
            .next_image_load_event_id
            .checked_add(1)
            .expect("image load-event id space exhausted");
        id
    }

    pub(crate) fn insert_pending_image_load_event(
        &mut self,
        handle: DomHandle,
        pending: super::PendingImageLoadEvent,
    ) -> bool {
        let std::collections::hash_map::Entry::Vacant(entry) =
            self.pending_image_load_events.entry(handle)
        else {
            return false;
        };
        entry.insert(pending);
        true
    }

    pub(crate) fn take_pending_image_load_event(
        &mut self,
        handle: DomHandle,
    ) -> Option<super::PendingImageLoadEvent> {
        self.pending_image_load_events.remove(&handle)
    }

    pub(crate) fn take_pending_image_load_event_if_matches(
        &mut self,
        handle: DomHandle,
        id: super::ImageLoadEventId,
    ) -> Option<super::PendingImageLoadEvent> {
        if !self
            .pending_image_load_events
            .get(&handle)
            .is_some_and(|pending| pending.id() == id)
        {
            return None;
        }
        self.pending_image_load_events.remove(&handle)
    }

    pub(crate) fn pending_media_load_sequence(
        &self,
        handle: DomHandle,
    ) -> Option<super::PendingMediaLoadSequence> {
        self.pending_media_load_sequences.get(&handle).copied()
    }

    pub(crate) fn next_media_load_sequence_id(&mut self) -> super::MediaLoadSequenceId {
        let id = super::MediaLoadSequenceId::new(self.next_media_load_sequence_id);
        self.next_media_load_sequence_id = self
            .next_media_load_sequence_id
            .checked_add(1)
            .expect("media load-sequence id space exhausted");
        id
    }

    pub(crate) fn insert_pending_media_load_sequence(
        &mut self,
        handle: DomHandle,
        pending: super::PendingMediaLoadSequence,
    ) -> bool {
        let std::collections::hash_map::Entry::Vacant(entry) =
            self.pending_media_load_sequences.entry(handle)
        else {
            return false;
        };
        entry.insert(pending);
        true
    }

    pub(crate) fn take_pending_media_load_sequence(
        &mut self,
        handle: DomHandle,
    ) -> Option<super::PendingMediaLoadSequence> {
        self.pending_media_load_sequences.remove(&handle)
    }

    pub(crate) fn take_pending_media_load_sequence_if_matches(
        &mut self,
        handle: DomHandle,
        id: super::MediaLoadSequenceId,
    ) -> Option<super::PendingMediaLoadSequence> {
        if !self
            .pending_media_load_sequences
            .get(&handle)
            .is_some_and(|pending| pending.id() == id)
        {
            return None;
        }
        self.pending_media_load_sequences.remove(&handle)
    }

    pub(crate) fn pending_text_track_load_sequence(
        &self,
        handle: DomHandle,
    ) -> Option<super::PendingTextTrackLoadSequence> {
        self.pending_text_track_load_sequences.get(&handle).cloned()
    }

    pub(crate) fn next_text_track_load_sequence_id(&mut self) -> super::TextTrackLoadSequenceId {
        let id = super::TextTrackLoadSequenceId::new(self.next_text_track_load_sequence_id);
        self.next_text_track_load_sequence_id = self
            .next_text_track_load_sequence_id
            .checked_add(1)
            .expect("text-track load-sequence id space exhausted");
        id
    }

    pub(crate) fn take_pending_text_track_load_sequence_if_matches(
        &mut self,
        handle: DomHandle,
        id: super::TextTrackLoadSequenceId,
    ) -> Option<super::PendingTextTrackLoadSequence> {
        if !self
            .pending_text_track_load_sequences
            .get(&handle)
            .is_some_and(|pending| pending.id() == id)
        {
            return None;
        }
        self.pending_text_track_load_sequences.remove(&handle)
    }

    pub(crate) fn register_lazy_media_load_candidate(&mut self, handle: DomHandle) {
        self.lazy_media_load_candidates.insert(handle);
    }

    pub(crate) fn remove_lazy_media_load_candidate(&mut self, handle: DomHandle) {
        self.lazy_media_load_candidates.remove(&handle);
    }

    pub(crate) fn lazy_media_load_candidates(&self) -> Vec<DomHandle> {
        self.lazy_media_load_candidates.iter().copied().collect()
    }

    pub(crate) fn set_current_image_request(
        &mut self,
        handle: DomHandle,
        request_key: Option<crate::types::ImageRequestKey>,
    ) {
        if let Some(request_key) = request_key {
            self.current_image_requests.insert(handle, request_key);
        } else {
            self.current_image_requests.remove(&handle);
        }
    }

    pub(crate) fn current_image_request_url(&self, handle: DomHandle) -> Option<&str> {
        self.current_image_request(handle)
            .map(crate::types::ImageRequestKey::url)
    }

    pub(crate) fn current_image_request(
        &self,
        handle: DomHandle,
    ) -> Option<&crate::types::ImageRequestKey> {
        self.current_image_requests.get(&handle)
    }

    pub(crate) fn begin_form_data_construction(&mut self, form_handle: DomHandle) -> bool {
        if self.constructing_form_data_forms.contains(&form_handle) {
            return false;
        }
        self.constructing_form_data_forms.push(form_handle);
        true
    }

    pub(crate) fn is_constructing_form_data_for(&self, form_handle: DomHandle) -> bool {
        self.constructing_form_data_forms.contains(&form_handle)
    }

    pub(crate) fn end_form_data_construction(&mut self, form_handle: DomHandle) {
        if let Some(index) = self
            .constructing_form_data_forms
            .iter()
            .rposition(|handle| *handle == form_handle)
        {
            self.constructing_form_data_forms.remove(index);
        }
    }

    pub(crate) fn begin_form_submission(&mut self, form_handle: DomHandle) -> bool {
        if self.active_form_submission_forms.contains(&form_handle) {
            return false;
        }
        self.active_form_submission_forms.push(form_handle);
        true
    }

    pub(crate) fn end_form_submission(&mut self, form_handle: DomHandle) {
        if let Some(index) = self
            .active_form_submission_forms
            .iter()
            .rposition(|handle| *handle == form_handle)
        {
            self.active_form_submission_forms.remove(index);
        }
    }

    pub(crate) fn begin_dialog_request_close(
        &mut self,
        opening: crate::dom::native::DialogOpening,
    ) -> bool {
        self.active_dialog_request_closes.insert(opening)
    }

    pub(crate) fn end_dialog_request_close(&mut self, opening: crate::dom::native::DialogOpening) {
        self.active_dialog_request_closes.remove(&opening);
    }

    pub(crate) fn observers(&self, _access: &ObserverStoreAccessToken) -> &ObserverStore {
        &self.observers
    }

    pub(crate) fn observers_mut(
        &mut self,
        _access: &ObserverStoreAccessToken,
    ) -> &mut ObserverStore {
        &mut self.observers
    }

    pub(crate) fn custom_element_definition_for_constructor(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        constructor: v8::Local<'_, v8::Function>,
    ) -> Option<(CustomElementRegistryKey, String, Option<String>)> {
        if let Some((name, extends_local_name)) = self
            .custom_elements
            .definition_for_constructor(scope, constructor)
        {
            return Some((
                CustomElementRegistryKey::global(self.custom_element_registry_owner_id()),
                name,
                extends_local_name,
            ));
        }
        if let Some((document, name, extends_local_name)) = self
            .child_custom_elements
            .iter()
            .filter(|(_, store)| !store.is_document_retired())
            .find_map(|(document, store)| {
                store
                    .definition_for_constructor(scope, constructor)
                    .map(|(name, extends_local_name)| (*document, name, extends_local_name))
            })
        {
            return Some((
                CustomElementRegistryKey::child_document(
                    self.custom_element_registry_owner_id(),
                    document,
                ),
                name,
                extends_local_name,
            ));
        }
        if let Some((scoped_id, name, extends_local_name)) = self
            .scoped_custom_elements
            .iter()
            .find_map(|(scoped_id, store)| {
                store
                    .definition_for_constructor(scope, constructor)
                    .map(|(name, extends_local_name)| (*scoped_id, name, extends_local_name))
            })
        {
            return Some((
                CustomElementRegistryKey::scoped(
                    self.custom_element_registry_owner_id(),
                    scoped_id,
                ),
                name,
                extends_local_name,
            ));
        }
        self.foreign_custom_elements
            .iter()
            .find_map(|(&key, store)| {
                store
                    .definition_for_constructor(scope, constructor)
                    .map(|(name, extends)| (key, name, extends))
            })
    }

    pub(crate) fn create_scoped_custom_elements_registry(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        registry: v8::Local<'_, v8::Object>,
    ) -> Option<u32> {
        let id = self.next_scoped_custom_elements_registry_id;
        if id == 0 {
            return None;
        }
        // Zero marks exhaustion. IDs must never wrap and alias a retained
        // registry, even after dead wrappers have been compacted.
        self.next_scoped_custom_elements_registry_id = id.checked_add(1).unwrap_or(0);
        self.scoped_custom_element_registry_wrappers
            .insert(id, v8::Weak::new(scope, registry));
        if id.is_multiple_of(64) {
            self.compact_scoped_custom_element_registry_wrappers();
        }
        let document = self
            .current_runtime_window_execution_context_identity(scope)
            .and_then(|identity| match identity.dispatch_scope() {
                OwnerDispatchScope::Child(handle) => {
                    self.child_browsing_context_document_handle(handle)
                }
                OwnerDispatchScope::Top | OwnerDispatchScope::LightweightPopup(_) => {
                    Some(self.document_handle())
                }
            })
            .unwrap_or_else(|| self.document_handle());
        self.scoped_custom_element_registry_documents
            .insert(document);
        Some(id)
    }

    pub(crate) fn document_uses_scoped_custom_element_registries(
        &self,
        document: DomHandle,
    ) -> bool {
        self.scoped_custom_element_registry_documents
            .contains(&document)
    }

    fn compact_scoped_custom_element_registry_wrappers(&mut self) {
        self.scoped_custom_element_registry_wrappers
            .retain(|_, registry| !registry.is_empty());
        let wrappers = &self.scoped_custom_element_registry_wrappers;
        self.scoped_custom_elements
            .retain(|id, _| wrappers.contains_key(id));
    }

    fn remove_scoped_custom_element_registry(&mut self, id: u32) {
        self.scoped_custom_element_registry_wrappers.remove(&id);
        self.scoped_custom_elements.remove(&id);
    }

    fn bind_custom_element_registry_association(
        &mut self,
        handle: DomHandle,
        association: CustomElementRegistryAssociation,
        retarget: bool,
    ) {
        let CustomElementRegistryAssociation::Registry(key) = association else {
            return;
        };
        let document = if self
            .dom_host()
            .node(handle)
            .is_some_and(|node| node.is_document())
        {
            handle
        } else {
            let Some(document) = self.dom_host().owner_document_handle(handle) else {
                return;
            };
            document
        };
        if key.is_scoped()
            && self
                .dom_host()
                .node(handle)
                .is_some_and(|node| node.is_element())
            && association
                != self.default_custom_element_registry_association_for_document(document)
        {
            self.scoped_custom_element_registry_documents
                .insert(document);
        }
        let owner = self.custom_element_registry_owner_id();
        let data = self
            .custom_elements_mut_for_registry_key(key)
            .registry_data();
        data.associate_document(owner, document, retarget);
        if key.owner() != owner {
            data.mark_shared_native_owners();
            if let Some(source) = self
                .custom_element_registry_bindings
                .as_ref()
                .and_then(|bindings| bindings.host(key.owner()))
            {
                let source = unsafe { &*source.as_ptr() };
                source.custom_element_registry_references_enabled.set(true);
                source.custom_element_registry_references_version.set(None);
            }
        }
        if data.has_shared_native_owners() {
            self.custom_element_registry_references_enabled.set(true);
        }
        self.custom_element_registry_references_version.set(None);
    }

    pub(crate) fn set_custom_element_registry_association(
        &mut self,
        handle: DomHandle,
        association: CustomElementRegistryAssociation,
    ) {
        if self.custom_element_registry_associations.get(&handle) == Some(&association) {
            return;
        }
        self.bind_custom_element_registry_association(handle, association, false);
        self.custom_element_registry_associations
            .insert(handle, association);
    }

    pub(crate) fn apply_custom_element_registry_association_retargets(
        &mut self,
        retargets: &[RegistryAssociationRetarget],
    ) {
        // Re-association is observable even when the registry itself does not
        // change: adopting a scoped-registry tree into another document moves
        // that document to the end of the registry's association order.
        // LinkedHashMap::insert moves existing entries to the back in O(1),
        // preserving last-retarget order without scanning unrelated entries.
        for retarget in retargets {
            self.bind_custom_element_registry_association(
                retarget.handle,
                retarget.association,
                true,
            );
            self.custom_element_registry_associations
                .insert(retarget.handle, retarget.association);
        }
    }

    pub(crate) fn custom_element_registry_association(
        &self,
        handle: DomHandle,
    ) -> Option<CustomElementRegistryAssociation> {
        self.custom_element_registry_associations
            .get(&handle)
            .copied()
    }

    pub(crate) fn custom_element_registry_associations_in_order(
        &self,
    ) -> impl Iterator<Item = (DomHandle, CustomElementRegistryAssociation)> + '_ {
        self.custom_element_registry_associations
            .iter()
            .map(|(handle, association)| (*handle, *association))
    }

    pub(in crate::native_bridge::context_host) fn retire_child_document_custom_elements(
        &mut self,
        document: DomHandle,
    ) {
        let key = CustomElementRegistryKey::child_document(
            self.custom_element_registry_owner_id(),
            document,
        );
        // The Document can still be observed after the frame changes owners.
        // Its default association remains usable even when the realm has not
        // yet materialized a registry wrapper.
        self.custom_element_registry_associations
            .entry(document)
            .or_insert(CustomElementRegistryAssociation::Registry(key));
        self.custom_element_registry_references_version.set(None);
        if let Some(store) = self.child_custom_elements.get(&document) {
            store.retire_document();
        }
    }

    pub(in crate::native_bridge::context_host) fn compact_child_custom_element_registries(
        &mut self,
    ) {
        let owner = self.custom_element_registry_owner_id();
        let bindings = self.custom_element_registry_bindings.as_ref();
        self.child_custom_elements.retain(|&document, store| {
            !store.is_document_retired()
                || bindings.is_some_and(|bindings| {
                    bindings
                        .has_live_wrapper(CustomElementRegistryKey::child_document(owner, document))
                })
        });
    }

    pub(crate) fn clear_custom_element_registry_associations_for_child_context(
        &mut self,
        child_handle: DomHandle,
    ) {
        self.custom_element_registry_references_version.set(None);
        let document_handle = self
            .child_browsing_context_document_handles
            .get(&child_handle)
            .copied();
        if let Some(document) = document_handle {
            self.scoped_custom_element_registry_documents
                .remove(&document);
        }
        let stale_handles = self
            .custom_element_registry_associations
            .iter()
            .filter_map(|(associated_handle, association)| {
                let registry_matches_child = matches!(
                    association,
                    CustomElementRegistryAssociation::Registry(key)
                        if key.owner() == self.custom_element_registry_owner_id()
                            && document_handle.is_some_and(|document| {
                                key.kind() == CustomElementRegistryKind::ChildDocument(document)
                            })
                );
                let document_matches_child = document_handle.is_some_and(|document_handle| {
                    *associated_handle == document_handle
                        || self.dom_host().owner_document_handle(*associated_handle)
                            == Some(document_handle)
                });
                if *associated_handle == child_handle
                    || registry_matches_child
                    || document_matches_child
                {
                    Some(*associated_handle)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        for handle in stale_handles {
            self.custom_element_registry_associations.remove(&handle);
        }
    }

    pub(crate) fn clear_custom_element_registry_associations_for_document(
        &mut self,
        document_handle: DomHandle,
    ) {
        self.scoped_custom_element_registry_documents
            .remove(&document_handle);
        self.custom_element_registry_references_version.set(None);
        let stale_handles = self
            .custom_element_registry_associations
            .keys()
            .copied()
            .filter(|associated_handle| {
                *associated_handle == document_handle
                    || self.dom_host().owner_document_handle(*associated_handle)
                        == Some(document_handle)
            })
            .collect::<Vec<_>>();
        for handle in stale_handles {
            self.custom_element_registry_associations.remove(&handle);
        }
    }

    pub(crate) fn effective_custom_element_registry_association(
        &self,
        handle: DomHandle,
    ) -> CustomElementRegistryAssociation {
        self.custom_element_registry_association(handle)
            .map(|association| {
                self.normalize_explicit_custom_element_registry_association(handle, association)
            })
            .unwrap_or_else(|| self.inferred_custom_element_registry_association(handle))
    }

    // A template has been created but is not yet attached. Detached fragment
    // parsing defers upgrades, so a constructor need not have run at this point.
    pub(crate) fn has_customized_template_definition(
        &self,
        template: DomHandle,
        parent: DomHandle,
        fragment_registry: Option<CustomElementRegistryAssociation>,
    ) -> bool {
        let dom = self.dom_host();
        let Some(element) = dom.node(template).and_then(|node| node.as_element()) else {
            return false;
        };
        let Some(name) = element
            .custom_element_is_name()
            .map(|name| name.as_str())
            .unwrap_or_else(|| element.attribute("is"))
        else {
            return false;
        };
        if dom.node_keeps_custom_element_registry_null(template) {
            return false;
        }
        let association = if self.custom_element_registry_association(template).is_some()
            || dom.owner_document_handle(template) != dom.owner_document_handle(parent)
        {
            self.effective_custom_element_registry_association(template)
        } else if let Some(registry) = fragment_registry {
            // The context's registry is assigned to the fragment's roots only
            // after parsing. Respect any nearer registry boundary in the tree.
            self.custom_element_registry_association(parent)
                .or_else(|| self.inherited_custom_element_registry_association(parent))
                .unwrap_or(registry)
        } else {
            self.effective_custom_element_registry_association(parent)
        };
        let CustomElementRegistryAssociation::Registry(key) = association else {
            return false;
        };
        self.custom_elements_for_registry_key(key)
            .and_then(|store| store.definition_extends_local_name(name))
            .is_some_and(|local| local.as_ref() == "template")
    }

    pub(crate) fn shadow_root_registry_attribute_policy(
        &self,
    ) -> impl Fn(DomHandle, DomHandle, &crate::dom::native::ShadowRootInit) -> bool + '_ {
        // Native serialization runs without author code. Reuse the document's
        // registry for this call, including normalization of explicit defaults.
        // Template contents can have a different owner document, so retain its
        // identity alongside the cached association.
        let cached_document_registry = std::cell::Cell::new(None);
        move |_, shadow_root, _| {
            let document = self.dom_host().owner_document_handle(shadow_root);
            let document_registry = match document {
                Some(document) => {
                    if let Some((cached_document, registry)) = cached_document_registry.get()
                        && cached_document == document
                    {
                        registry
                    } else {
                        let registry = self.effective_custom_element_registry_association(document);
                        cached_document_registry.set(Some((document, registry)));
                        registry
                    }
                }
                None => CustomElementRegistryAssociation::Null,
            };
            let shadow_registry = match self.custom_element_registry_association(shadow_root) {
                Some(CustomElementRegistryAssociation::Registry(key))
                    if document.is_some()
                        && key.is_global()
                        && key.owner() == self.custom_element_registry_owner_id() =>
                {
                    document_registry
                }
                Some(association) => association,
                None => self.inferred_custom_element_registry_association(shadow_root),
            };
            match (document_registry, shadow_registry) {
                (
                    CustomElementRegistryAssociation::Null,
                    CustomElementRegistryAssociation::Null,
                ) => false,
                (
                    CustomElementRegistryAssociation::Registry(document_key),
                    CustomElementRegistryAssociation::Registry(shadow_key),
                ) if document_key == shadow_key && document_key.is_document_default_backed() => {
                    false
                }
                _ => true,
            }
        }
    }

    fn inferred_custom_element_registry_association(
        &self,
        handle: DomHandle,
    ) -> CustomElementRegistryAssociation {
        if let Some(association) = self.inherited_custom_element_registry_association(handle) {
            return association;
        }
        let Some(document_handle) = self.dom_host().owner_document_handle(handle) else {
            return CustomElementRegistryAssociation::Null;
        };
        if handle != document_handle {
            return self.effective_custom_element_registry_association(document_handle);
        }
        self.default_custom_element_registry_association_for_document(document_handle)
    }

    fn normalize_explicit_custom_element_registry_association(
        &self,
        handle: DomHandle,
        association: CustomElementRegistryAssociation,
    ) -> CustomElementRegistryAssociation {
        if !matches!(association, CustomElementRegistryAssociation::Registry(key)
            if key.is_global() && key.owner() == self.custom_element_registry_owner_id())
        {
            return association;
        }
        let Some(document_handle) = self.dom_host().owner_document_handle(handle) else {
            return association;
        };
        let owner_default = if handle == document_handle {
            self.default_custom_element_registry_association_for_document(document_handle)
        } else {
            self.effective_custom_element_registry_association(document_handle)
        };
        if owner_default
            == CustomElementRegistryAssociation::Registry(CustomElementRegistryKey::global(
                self.custom_element_registry_owner_id(),
            ))
        {
            association
        } else {
            owner_default
        }
    }

    pub(crate) fn default_custom_element_registry_association_for_document(
        &self,
        document_handle: DomHandle,
    ) -> CustomElementRegistryAssociation {
        if self
            .child_browsing_context_host_for_document_handle(document_handle)
            .is_some()
        {
            return CustomElementRegistryAssociation::Registry(
                CustomElementRegistryKey::child_document(
                    self.custom_element_registry_owner_id(),
                    document_handle,
                ),
            );
        }
        if document_handle == self.dom_host().document_handle() {
            return CustomElementRegistryAssociation::Registry(CustomElementRegistryKey::global(
                self.custom_element_registry_owner_id(),
            ));
        }
        CustomElementRegistryAssociation::Null
    }

    fn inherited_custom_element_registry_association(
        &self,
        handle: DomHandle,
    ) -> Option<CustomElementRegistryAssociation> {
        let mut current = Some(handle);
        while let Some(candidate) = current {
            if candidate != handle
                && let Some(association) = self.custom_element_registry_association(candidate)
            {
                return Some(association);
            }
            if self
                .dom_host()
                .node_keeps_custom_element_registry_null(candidate)
            {
                return Some(CustomElementRegistryAssociation::Null);
            }
            current = self
                .dom_host()
                .node(candidate)
                .and_then(|node| node.parent_node())
                .or_else(|| self.dom_host().shadow_root_host(candidate));
        }
        None
    }

    pub(crate) fn custom_element_registry_value_for_handle<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Value>> {
        match self.effective_custom_element_registry_association(handle) {
            CustomElementRegistryAssociation::Null => Some(v8::null(scope).into()),
            CustomElementRegistryAssociation::Registry(key) if key.is_document_default_backed() => {
                let document_handle = self.dom_host().owner_document_handle(handle)?;
                let host_ptr = self as *mut Self;
                let document = self.bridge.wrap_handle(scope, host_ptr, document_handle)?;
                let context = document.get_creation_context(scope)?;
                let scope = &mut v8::ContextScope::new(scope, context);
                self.custom_element_registry_object_for_key(scope, key)
                    .map(Into::into)
            }
            CustomElementRegistryAssociation::Registry(key) => self
                .custom_element_registry_object_for_key(scope, key)
                .map(Into::into),
        }
    }

    pub(crate) fn custom_element_registry_object_for_key<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        key: CustomElementRegistryKey,
    ) -> Option<v8::Local<'s, v8::Object>> {
        if key.owner() != self.custom_element_registry_owner_id() {
            return self
                .custom_element_registry_bindings
                .as_ref()?
                .wrapper(scope, key);
        }
        match key.kind() {
            CustomElementRegistryKind::Global => {
                crate::custom_elements::custom_elements_registry_for_current_realm(scope, None).ok()
            }
            CustomElementRegistryKind::ChildDocument(document) => {
                crate::custom_elements::custom_elements_registry_for_current_realm(
                    scope,
                    Some(document),
                )
                .ok()
            }
            CustomElementRegistryKind::Scoped(id) => {
                let registry = self
                    .scoped_custom_element_registry_wrappers
                    .get(&id)
                    .and_then(|registry| registry.to_local(scope));
                if registry.is_none() {
                    self.remove_scoped_custom_element_registry(id);
                }
                registry
            }
        }
    }

    pub(crate) fn child_browsing_context_constructor_prototype<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        child_handle: DomHandle,
        prototype_name: &str,
    ) -> Option<v8::Local<'s, v8::Value>> {
        let window = self.existing_child_browsing_context_window_wrapper(scope, child_handle)?;
        let constructor =
            window.get(scope, crate::util::v8_string(scope, prototype_name)?.into())?;
        let constructor = v8::Local::<v8::Object>::try_from(constructor).ok()?;
        constructor.get(scope, crate::util::v8str(scope, "prototype").into())
    }

    pub(crate) fn child_browsing_context_relevant_context<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        child_handle: DomHandle,
    ) -> Option<v8::Local<'s, v8::Context>> {
        let window = self.existing_child_browsing_context_window_wrapper(scope, child_handle)?;
        window.get_creation_context(scope)
    }

    pub(crate) fn custom_elements_for_registry_key(
        &self,
        key: CustomElementRegistryKey,
    ) -> Option<&CustomElementStore> {
        if key.owner() != self.custom_element_registry_owner_id() {
            return self.foreign_custom_elements.get(&key);
        }
        match key.kind() {
            CustomElementRegistryKind::Global => Some(&self.custom_elements),
            CustomElementRegistryKind::ChildDocument(document) => {
                self.child_custom_elements.get(&document)
            }
            CustomElementRegistryKind::Scoped(id) => self.scoped_custom_elements.get(&id),
        }
    }

    pub(crate) fn custom_elements_mut_for_registry_key(
        &mut self,
        key: CustomElementRegistryKey,
    ) -> &mut CustomElementStore {
        if key.owner() != self.custom_element_registry_owner_id() {
            let data = self
                .custom_element_registry_bindings
                .as_ref()
                .and_then(|bindings| bindings.data(key));
            return self.foreign_custom_elements.entry(key).or_insert_with(|| {
                data.map(CustomElementStore::for_registry)
                    .unwrap_or_default()
            });
        }
        match key.kind() {
            CustomElementRegistryKind::Global => &mut self.custom_elements,
            CustomElementRegistryKind::ChildDocument(document) => {
                self.child_custom_elements.entry(document).or_default()
            }
            CustomElementRegistryKind::Scoped(id) => {
                self.scoped_custom_elements.entry(id).or_default()
            }
        }
    }

    pub(crate) fn custom_element_registry_owner_id(&self) -> NativeDomHostId {
        self.bridge.identity.native_host_id()
    }

    fn custom_element_store_entries_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut CustomElementStore> {
        std::iter::once(&mut self.custom_elements)
            .chain(self.child_custom_elements.values_mut())
            .chain(self.scoped_custom_elements.values_mut())
            .chain(self.foreign_custom_elements.values_mut())
    }

    pub(crate) fn custom_element_reactions_mut(&mut self) -> &mut CustomElementReactionCoordinator {
        &mut self.custom_element_reactions
    }

    pub(crate) fn enter_parser_pause(&mut self) -> crate::document_runtime::ParserPauseGuard {
        unsafe { &mut *self.document_runtime }.enter_parser_pause()
    }

    pub(crate) fn should_checkpoint_before_parser_custom_element_constructor(&self) -> bool {
        unsafe { &*self.document_runtime }
            .should_checkpoint_before_parser_custom_element_constructor()
    }

    pub(crate) fn custom_elements_for_node_handle(
        &self,
        handle: DomHandle,
    ) -> Option<&CustomElementStore> {
        if self.custom_elements.owns_custom_element_handle(handle) {
            return Some(&self.custom_elements);
        }
        if let Some((_, store)) = self
            .child_custom_elements
            .iter()
            .find(|(_, store)| store.owns_custom_element_handle(handle))
        {
            return Some(store);
        }
        if let Some((_, store)) = self
            .scoped_custom_elements
            .iter()
            .find(|(_, store)| store.owns_custom_element_handle(handle))
        {
            return Some(store);
        }
        if let Some(store) = self
            .foreign_custom_elements
            .values()
            .find(|store| store.owns_custom_element_handle(handle))
        {
            return Some(store);
        }
        match self.effective_custom_element_registry_association(handle) {
            CustomElementRegistryAssociation::Null => None,
            CustomElementRegistryAssociation::Registry(key) => {
                self.custom_elements_for_registry_key(key)
            }
        }
    }

    pub(crate) fn custom_element_registry_key_for_owned_handle(
        &self,
        handle: DomHandle,
    ) -> Option<CustomElementRegistryKey> {
        if self.custom_elements.owns_custom_element_handle(handle) {
            return Some(CustomElementRegistryKey::global(
                self.custom_element_registry_owner_id(),
            ));
        }
        if let Some(document) = self
            .child_custom_elements
            .iter()
            .find_map(|(document, store)| {
                store
                    .owns_custom_element_handle(handle)
                    .then_some(*document)
            })
        {
            return Some(CustomElementRegistryKey::child_document(
                self.custom_element_registry_owner_id(),
                document,
            ));
        }
        if let Some(scoped_id) =
            self.scoped_custom_elements
                .iter()
                .find_map(|(scoped_id, store)| {
                    store
                        .owns_custom_element_handle(handle)
                        .then_some(*scoped_id)
                })
        {
            return Some(CustomElementRegistryKey::scoped(
                self.custom_element_registry_owner_id(),
                scoped_id,
            ));
        }
        if let Some((&key, _)) = self
            .foreign_custom_elements
            .iter()
            .find(|(_, store)| store.owns_custom_element_handle(handle))
        {
            return Some(key);
        }
        match self.effective_custom_element_registry_association(handle) {
            CustomElementRegistryAssociation::Null => None,
            CustomElementRegistryAssociation::Registry(key) => Some(key),
        }
    }

    pub(crate) fn custom_elements_mut_for_node_handle(
        &mut self,
        handle: DomHandle,
    ) -> &mut CustomElementStore {
        let key = self
            .custom_element_registry_key_for_owned_handle(handle)
            .unwrap_or(CustomElementRegistryKey::global(
                self.custom_element_registry_owner_id(),
            ));
        self.custom_elements_mut_for_registry_key(key)
    }

    pub(crate) fn upgraded_custom_element_handles(&self) -> impl Iterator<Item = DomHandle> + '_ {
        std::iter::once(&self.custom_elements)
            .chain(self.child_custom_elements.values())
            .chain(self.scoped_custom_elements.values())
            .chain(self.foreign_custom_elements.values())
            .flat_map(CustomElementStore::upgraded_handles)
    }

    pub(crate) fn custom_elements_subtree_lifecycle_quiescent(&self) -> bool {
        self.custom_elements.is_subtree_lifecycle_quiescent()
            && self
                .child_custom_elements
                .values()
                .all(CustomElementStore::is_subtree_lifecycle_quiescent)
            && self
                .scoped_custom_elements
                .values()
                .all(CustomElementStore::is_subtree_lifecycle_quiescent)
            && self
                .foreign_custom_elements
                .values()
                .all(CustomElementStore::is_subtree_lifecycle_quiescent)
    }

    pub(crate) fn note_parser_defined_autonomous_custom_element(&mut self, name: &str) {
        if self
            .parser_defined_autonomous_custom_elements
            .iter()
            .any(|existing| existing == name)
        {
            return;
        }
        self.parser_defined_autonomous_custom_elements
            .push_back(name.to_owned());
    }

    pub(crate) fn drain_parser_defined_autonomous_custom_elements(&mut self) -> Vec<String> {
        self.parser_defined_autonomous_custom_elements
            .drain(..)
            .collect()
    }

    pub(crate) fn note_parser_custom_element_handoff_replacement(
        &mut self,
        placeholder: DomHandle,
        constructed: DomHandle,
    ) {
        self.parser_custom_element_handoff_replacements
            .insert(placeholder, constructed);
    }

    pub(crate) fn parser_custom_element_handoff_replacements_snapshot(
        &self,
    ) -> Vec<(DomHandle, DomHandle)> {
        self.parser_custom_element_handoff_replacements
            .iter()
            .map(|(placeholder, constructed)| (*placeholder, *constructed))
            .collect()
    }

    pub(crate) fn compact_parser_custom_element_handoff_replacements(&mut self) {
        let stale = self
            .parser_custom_element_handoff_replacements
            .iter()
            .filter_map(|(placeholder, constructed)| {
                let placeholder_alive = self.dom_host().node(*placeholder).is_some();
                let constructed_alive = self.dom_host().node(*constructed).is_some();
                (!placeholder_alive || !constructed_alive).then_some(*placeholder)
            })
            .collect::<Vec<_>>();
        for placeholder in stale {
            self.parser_custom_element_handoff_replacements
                .remove(&placeholder);
        }
    }

    pub(crate) fn take_pending_custom_element_wrapper_for<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        new_target: v8::Local<'_, v8::Function>,
    ) -> Option<crate::custom_elements::PendingCustomElementConstruction<'s>> {
        if let Some(bindings) = &self.custom_element_registry_bindings {
            return bindings.take_pending_construction(scope, new_target);
        }
        self.custom_element_store_entries_mut()
            .find_map(|store| store.take_pending_wrapper_for(scope, new_target))
    }

    pub(crate) fn pending_custom_element_html_constructor(
        &self,
        scope: &mut v8::PinScope<'_, '_>,
        new_target: v8::Local<'_, v8::Function>,
    ) -> Option<crate::custom_elements::PendingHtmlConstructor> {
        if let Some(bindings) = &self.custom_element_registry_bindings {
            return bindings.pending_html_constructor(scope, new_target);
        }
        std::iter::once(&self.custom_elements)
            .chain(self.child_custom_elements.values())
            .chain(self.scoped_custom_elements.values())
            .chain(self.foreign_custom_elements.values())
            .find_map(|store| store.pending_html_constructor(scope, new_target))
    }

    pub(crate) fn renderer_backend_node_id_for_live_handle(
        &self,
        handle: DomHandle,
    ) -> Option<u32> {
        let identity_handle = self.dom_host().document_identity_handle(handle)?;
        let document_id = self.document_id_for_backend_node_identity_handle(identity_handle)?;
        Some(self.renderer_backend_node_id_for_document(document_id, handle))
    }

    pub(crate) fn renderer_backend_node_id_for_document(
        &self,
        document_id: crate::frame_owner_model::DocumentId,
        handle: DomHandle,
    ) -> u32 {
        self.backend_node_registry
            .borrow_mut()
            .id_for_node(document_id, handle)
    }

    pub(crate) fn renderer_backend_node_id_for_object<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        document_id: crate::frame_owner_model::DocumentId,
        object: v8::Local<'s, v8::Object>,
    ) -> Option<u32> {
        crate::runtime::backend_node_id_for_object(
            &self.backend_node_registry,
            scope,
            document_id,
            object,
        )
    }

    pub(crate) fn renderer_backend_node_id_for_detached_document(
        &self,
        document_id: crate::frame_owner_model::DocumentId,
        handle: DomHandle,
        tree_document: DomHandle,
        creator_document: DomHandle,
    ) -> u32 {
        self.backend_node_registry
            .borrow_mut()
            .id_for_detached_document_node(document_id, handle, tree_document, creator_document)
    }

    pub(crate) fn renderer_dom_agent_state(&self) -> crate::runtime::RendererDomAgentState {
        self.dom_agent_state.clone()
    }

    pub(crate) fn document_id_for_backend_node_identity_handle(
        &self,
        handle: DomHandle,
    ) -> Option<crate::frame_owner_model::DocumentId> {
        let document_handle = self.dom_host().owner_document_handle(handle)?;
        if document_handle == self.dom_host().document_handle() {
            return self
                .current_main_document_task_owner()
                .map(|owner| owner.document_id);
        }
        let child_handle = self.child_browsing_context_host_for_document_handle(document_handle)?;
        self.frame_owner_current_child_snapshot(child_handle)
            .map(|snapshot| snapshot.document_id)
    }
}
