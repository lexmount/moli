use crate::SharedWebStorageStore;
use crate::native_bridge::{OwnerDispatchScope, WindowDocumentOwner};
use crate::style_engine::media_list::{DocumentMedia, media_list_matches};
use std::rc::Rc;

#[cfg(feature = "devtools")]
use std::collections::HashSet;

use super::{
    PageScriptHost,
    layout::LayoutInputChange,
    permissions::{permission_names_match, permission_override_name},
};
use crate::{
    document_runtime::{DocumentRuntime, DomHandle},
    dom::native::{
        DocumentReadyState, DomStylesheetOwnerChange, DomStylesheetOwnerChangeKind, FocusTarget,
        Node,
    },
    network::context::DocumentResourceLoader,
    style_engine::{
        AdoptedStyleSheetInstallation, AncestorQueries, CssCustomPropertyRegistration,
        OwnedStyleSourceDocumentContext, PreparedStyleWorldUpdate, StyleMutationEffect,
        StyleObservationSnapshot, StyleViewport, StylesheetResourceSnapshot, StyloStyleEnvironment,
        StyloStylesheetSource,
    },
    {
        RendererWebStorageHandles,
        context_bootstrap::{SharedStorageBucketStore, WeakIndexedDbManager},
        types::SubresourceResourceType,
    },
};
use dom::ElementState as StyloElementState;

#[cfg(feature = "devtools")]
use crate::native_bridge::element::label_control_handle;

fn push_unique_handle(handles: &mut Vec<DomHandle>, handle: DomHandle) {
    if !handles.contains(&handle) {
        handles.push(handle);
    }
}

#[cfg(feature = "devtools")]
fn pointer_chain_for_input_hit(runtime: &PageScriptHost, hit: Option<DomHandle>) -> Vec<DomHandle> {
    let dom = runtime.dom_host();
    let mut chain = Vec::new();
    let mut visited = HashSet::new();
    let mut current = hit;
    while let Some(target) = current {
        if !visited.insert(target) || !dom.is_connected(target) {
            break;
        }
        // Like :focus-within, pointer states stop at the innermost top
        // layer in each document. The embedding frame is a separate hit.
        for handle in dom.focus_within_ancestors(Some(target)) {
            push_unique_handle(&mut chain, handle);
            if let Some(control) = label_control_handle(runtime, handle) {
                push_unique_handle(&mut chain, control);
            }
        }
        current = dom
            .owner_document_handle(target)
            .and_then(|document| runtime.child_browsing_context_host_for_document_handle(document));
    }
    chain
}

impl PageScriptHost {
    pub(crate) fn with_query_containers<R>(
        &self,
        handle: DomHandle,
        read: impl FnOnce(&style::stylist::Stylist, moli_selector::StyloElement<'_>) -> R,
    ) -> Option<R> {
        let document = self.dom_host().owner_document_handle(handle)?;
        self.style_engine.with_query_containers(
            self.dom_host(),
            document,
            handle,
            self.sampled_container_sizes(document),
            read,
        )
    }

    pub(crate) fn style_environment_for_document(
        &self,
        document: DomHandle,
    ) -> StyloStyleEnvironment {
        StyloStyleEnvironment::from_emulated_media(self.emulated_media())
            .for_document(self.dom_host(), Some(document))
    }

    pub(in crate::native_bridge) fn document_media(
        &self,
        document: DomHandle,
    ) -> Rc<DocumentMedia> {
        // A retained node may outlive its window. Never recreate a retired style world.
        if self.page_context_resources_closed
            || (document != self.document_handle()
                && self
                    .owner_dispatch_scope_for_node(document)
                    .and_then(|owner| self.window_document_handle_for_dispatch_scope(owner))
                    != Some(document))
        {
            return Rc::default();
        }
        self.style_engine.document_media(document)
    }

    pub(super) fn media_device_for_document(
        &self,
        document: DomHandle,
    ) -> Option<Rc<style::device::Device>> {
        let mode = self.dom_host().node(document)?.as_document()?.quirks_mode();
        Some(self.document_media(document).device(
            crate::native_bridge::element::style_viewport_for_document(self, document),
            self.style_environment_for_document(document),
            mode,
        ))
    }

    pub(crate) fn media_query_matches_for_document(
        &self,
        document: DomHandle,
        media: &str,
    ) -> bool {
        let Some(node) = self.dom_host().node(document).and_then(Node::as_document) else {
            return false;
        };
        if media.is_empty() {
            return true;
        }
        let state = self.document_media(document);
        let device = state.device(
            crate::native_bridge::element::style_viewport_for_document(self, document),
            self.style_environment_for_document(document),
            node.quirks_mode(),
        );
        let queries = state.media_attribute(media, node.base_url(), device.quirks_mode());
        media_list_matches(&queries, &device)
    }

    pub(crate) fn parsed_media_matches_for_document(
        &self,
        document: DomHandle,
        media: &style::media_queries::MediaList,
    ) -> bool {
        self.media_device_for_document(document)
            .is_some_and(|device| media_list_matches(media, &device))
    }

    pub(in crate::native_bridge) fn has_animated_ancestor(
        &self,
        document: DomHandle,
        handle: DomHandle,
    ) -> bool {
        self.style_engine.has_animated_ancestor(document, handle)
    }

    pub(crate) fn is_rendered_after_style_observation(&self, handle: DomHandle) -> bool {
        self.is_rendered_with_observed_ancestors(handle, None)
    }

    pub(in crate::native_bridge) fn is_rendered_with_observed_ancestors(
        &self,
        handle: DomHandle,
        ancestors: Option<&mut AncestorQueries<bool>>,
    ) -> bool {
        self.style_engine
            .is_rendered_after_style_observation(self.dom_host(), handle, ancestors)
    }

    pub(crate) fn documents_with_adopted_style_sheets(&self) -> Vec<DomHandle> {
        self.style_engine.documents_with_adopted_style_sheets()
    }

    pub(crate) fn create_live_stylesheet(
        &self,
        document: DomHandle,
        css_text: &str,
        base_url: url::Url,
        allow_import_rules: style::stylesheets::AllowImportRules,
    ) -> crate::live_stylesheet::LiveStylesheetRef {
        let quirks_mode = self
            .dom_host()
            .node(document)
            .and_then(crate::dom::native::Node::as_document)
            .map(|document| document.quirks_mode())
            .unwrap_or(style::context::QuirksMode::NoQuirks);
        self.live_stylesheets.create(
            css_text,
            base_url,
            quirks_mode,
            allow_import_rules,
            self.style_engine.author_shared_lock(),
        )
    }

    fn create_inline_live_stylesheet_with_shared_initial_contents(
        &self,
        document: DomHandle,
        css_text: &str,
        base_url: url::Url,
    ) -> crate::live_stylesheet::LiveStylesheetRef {
        let quirks_mode = self
            .dom_host()
            .node(document)
            .and_then(crate::dom::native::Node::as_document)
            .map(|document| document.quirks_mode())
            .unwrap_or(style::context::QuirksMode::NoQuirks);
        self.live_stylesheets
            .create_inline_with_shared_initial_contents(
                css_text,
                base_url,
                quirks_mode,
                self.style_engine.author_shared_lock(),
            )
    }

    fn create_linked_live_stylesheet_template(
        &self,
        document: DomHandle,
        css_text: &str,
        base_url: url::Url,
        parsed_stylesheet: Option<&moli_stylesheet_blocking::StylesheetImportParsedResponse>,
    ) -> crate::live_stylesheet::LiveStylesheetRef {
        let quirks_mode = self
            .dom_host()
            .node(document)
            .and_then(crate::dom::native::Node::as_document)
            .map(|document| document.quirks_mode())
            .unwrap_or(style::context::QuirksMode::NoQuirks);
        self.live_stylesheets
            .create_linked_resource_template_with_shared_initial_contents(
                css_text,
                base_url,
                quirks_mode,
                self.style_engine.author_shared_lock(),
                parsed_stylesheet,
            )
    }

    fn create_live_stylesheet_from_shared_initial_contents(
        &self,
        shared_contents: std::sync::Arc<crate::live_stylesheet::SharedStylesheetContents>,
    ) -> crate::live_stylesheet::LiveStylesheetRef {
        self.live_stylesheets.create_from_shared_initial_contents(
            shared_contents,
            self.style_engine.author_shared_lock(),
        )
    }

    fn create_live_stylesheet_from_parsed_source(
        &self,
        document: DomHandle,
        source: &crate::style_engine::StyloStylesheetSource,
    ) -> Option<crate::live_stylesheet::LiveStylesheetRef> {
        let parsed_stylesheet = source.parsed_stylesheet()?;
        let quirks_mode = self
            .dom_host()
            .node(document)
            .and_then(crate::dom::native::Node::as_document)
            .map(|document| document.quirks_mode())
            .unwrap_or(style::context::QuirksMode::NoQuirks);
        Some(self.live_stylesheets.create_from_parsed_stylesheet(
            &parsed_stylesheet,
            source.base_url().clone(),
            quirks_mode,
            style::stylesheets::AllowImportRules::Yes,
        ))
    }

    pub(crate) fn prepare_linked_stylesheet_resource(
        &self,
        owner: DomHandle,
        css_text: &str,
        base_url: url::Url,
        sheet_url: url::Url,
        origin_clean: bool,
        parsed_stylesheet: Option<&moli_stylesheet_blocking::StylesheetImportParsedResponse>,
    ) -> Option<crate::document_runtime::PreparedLinkedStylesheetResource> {
        let document = self.dom_host().owner_document_handle(owner)?;
        let template = self.create_linked_live_stylesheet_template(
            document,
            css_text,
            base_url,
            parsed_stylesheet,
        );
        let (has_import_rules, import_urls) = template.top_level_import_state();
        if !has_import_rules {
            template.share_initial_contents();
        }
        let source = crate::style_engine::StyloStylesheetSource::from_live_stylesheet(&template)
            .with_sheet_url(sheet_url)
            .with_origin_clean(origin_clean);
        Some(
            crate::document_runtime::PreparedLinkedStylesheetResource::new(
                source,
                import_urls,
                has_import_rules,
            ),
        )
    }

    pub(crate) fn live_stylesheet(
        &self,
        id: crate::live_stylesheet::StylesheetId,
    ) -> Option<crate::live_stylesheet::LiveStylesheetRef> {
        self.live_stylesheets.get(id)
    }

    pub(crate) fn create_live_stylesheet_wrapper_lease(
        &self,
        stylesheet: crate::live_stylesheet::LiveStylesheetRef,
    ) -> (
        crate::live_stylesheet::StylesheetWrapperLeaseId,
        crate::live_stylesheet::StylesheetWrapperLease,
    ) {
        self.live_stylesheets.create_wrapper_lease(stylesheet)
    }

    pub(crate) fn replace_live_stylesheet_wrapper_lease(
        &self,
        id: crate::live_stylesheet::StylesheetWrapperLeaseId,
        stylesheet: Option<crate::live_stylesheet::LiveStylesheetRef>,
    ) -> bool {
        self.live_stylesheets.replace_wrapper_lease(id, stylesheet)
    }

    pub(crate) fn retain_native_css_rule_wrapper(
        &self,
        existing_id: Option<crate::live_stylesheet::StylesheetRuleWrapperLeaseId>,
        binding: crate::live_stylesheet::StylesheetRuleWrapperBinding,
    ) -> Option<(
        crate::live_stylesheet::StylesheetRuleWrapperLeaseId,
        Option<crate::live_stylesheet::StylesheetRuleWrapperLease>,
    )> {
        self.live_stylesheets
            .retain_rule_wrapper(existing_id, binding)
    }

    pub(crate) fn with_native_css_rule_wrapper<R>(
        &self,
        id: crate::live_stylesheet::StylesheetRuleWrapperLeaseId,
        read: impl FnOnce(&crate::live_stylesheet::StylesheetRuleWrapperBinding) -> R,
    ) -> Option<R> {
        self.live_stylesheets.with_rule_wrapper(id, read)
    }

    pub(crate) fn attached_live_stylesheet_rule_wrapper_path(
        &self,
        id: crate::live_stylesheet::StylesheetRuleWrapperLeaseId,
        expected_stylesheet_id: crate::live_stylesheet::StylesheetId,
    ) -> Option<Vec<usize>> {
        self.live_stylesheets
            .attached_rule_wrapper_path(id, expected_stylesheet_id)
    }

    pub(crate) fn imported_live_stylesheet_for_rule_wrapper(
        &self,
        id: crate::live_stylesheet::StylesheetRuleWrapperLeaseId,
        expected_stylesheet_id: crate::live_stylesheet::StylesheetId,
    ) -> Option<crate::live_stylesheet::LiveStylesheetRef> {
        self.live_stylesheets
            .imported_stylesheet_for_rule_wrapper(id, expected_stylesheet_id)
    }

    pub(crate) fn retain_linked_stylesheet_import_options(
        &self,
        owner: DomHandle,
        terminal: &crate::stylesheet_blocking::StylesheetFetchTerminal,
    ) {
        let document_policy = self
            .dom_host()
            .owner_document_handle(owner)
            .and_then(|document| {
                crate::context_bootstrap::document_referrer_policy_for_native_document(
                    self, document,
                )
            });
        let document_options = crate::stylesheet_blocking::StylesheetFetchOptions::default()
            .with_document_referrer_policy(document_policy);
        if let Some(options) =
            crate::document_runtime::stylesheet_import_options(terminal, &document_options)
            && let Some(stylesheet) = self.linked_live_stylesheet(owner)
        {
            stylesheet.set_import_options(options);
        }
    }

    pub(crate) fn install_and_refresh_live_stylesheet_import_graph<'response>(
        &mut self,
        root: crate::document_runtime::ConnectedStyleImportRoot,
        response_groups: impl IntoIterator<
            Item = (
                Option<crate::stylesheet_blocking::StylesheetImportRuleId>,
                &'response [crate::live_stylesheet::LiveStylesheetImportResponse],
            ),
        >,
    ) -> Option<bool> {
        let document_policy =
            self.dom_host()
                .owner_document_handle(root.owner)
                .and_then(|document| {
                    crate::context_bootstrap::document_referrer_policy_for_native_document(
                        self, document,
                    )
                });
        let stylesheet = self.live_stylesheets.get(root.stylesheet_id)?;
        let mut options = stylesheet
            .import_options()
            .unwrap_or_default()
            .with_document_referrer_policy(document_policy);
        if options.environment_encoding().is_none() {
            options = options.with_environment_encoding(
                self.dom_host()
                    .owner_document_handle(root.owner)
                    .and_then(|document| {
                        self.dom_host().document_character_set_for_handle(document)
                    })
                    .map(str::to_owned),
            );
        }
        stylesheet.set_import_options(options);
        let successful = self.live_stylesheets.install_import_graph(
            root.stylesheet_id,
            root.contents_revision,
            root.import_generation,
            response_groups,
            root.root_resource_url.as_ref(),
        )?;
        // Some(false) still installs the valid branches of a partial graph.
        // Only a stale root (None) must skip refreshing the cascade.
        let dom_host = self.dom_host() as *const _;
        let refreshed = self.style_engine.refresh_owner_live_stylesheet_with_host(
            unsafe { &*dom_host },
            root.owner,
            root.stylesheet_id,
        ) || self.style_engine.refresh_linked_live_stylesheet_with_host(
            unsafe { &*dom_host },
            root.owner,
            root.stylesheet_id,
        );
        if refreshed {
            self.request_realtime_rendering_opportunity();
            self.clear_layout_rect_cache();
            self.queue_stylesheet_source_css_projection(root.owner);
        }
        Some(successful)
    }

    pub(crate) fn install_owner_live_stylesheet(&mut self, owner: DomHandle) {
        let dom_host: *const crate::dom::native::DomHost = self.dom_host();
        if self
            .style_engine
            .owner_live_stylesheet_with_host(unsafe { &*dom_host }, owner)
            .is_some()
        {
            return;
        }
        let Some(source) = self.style_engine.owner_style_sheet_processing_source(owner) else {
            return;
        };
        let Some(document) = unsafe { &*dom_host }.owner_document_handle(owner) else {
            return;
        };
        let stylesheet = self.create_inline_live_stylesheet_with_shared_initial_contents(
            document,
            source.css_text(),
            source.parser_base().clone(),
        );
        let media = unsafe { &*dom_host }
            .get_attribute(owner, "media")
            .unwrap_or_default();
        stylesheet.set_media_text(&media);
        self.style_engine.install_owner_live_stylesheet_with_host(
            unsafe { &*dom_host },
            owner,
            stylesheet,
        );
    }

    fn refresh_owner_live_stylesheet_attributes(&mut self, owner: DomHandle) {
        let Some(stylesheet) = self.owner_live_stylesheet(owner) else {
            return;
        };
        let dom_host: *const crate::dom::native::DomHost = self.dom_host();
        let media = unsafe { &*dom_host }
            .get_attribute(owner, "media")
            .unwrap_or_default();
        stylesheet.set_media_text(&media);
        self.style_engine.refresh_owner_live_stylesheet_with_host(
            unsafe { &*dom_host },
            owner,
            stylesheet.id(),
        );
    }

    fn refresh_linked_live_stylesheet_attributes(&mut self, owner: DomHandle) {
        let Some(stylesheet) = self.linked_live_stylesheet(owner) else {
            return;
        };
        let media = self
            .dom_host()
            .get_attribute(owner, "media")
            .unwrap_or_default();
        let media_changed = stylesheet.set_media_text(&media).affects_cascade();
        let disabled_changed = stylesheet
            .set_disabled(self.dom_host().get_attribute(owner, "disabled").is_some())
            .affects_cascade();
        if !(media_changed || disabled_changed) {
            return;
        }
        let dom_host = self.dom_host() as *const _;
        self.style_engine.refresh_linked_live_stylesheet_with_host(
            unsafe { &*dom_host },
            owner,
            stylesheet.id(),
        );
        self.clear_layout_rect_cache();
    }

    fn apply_page_network_policy_to_document_loader(&self, loader: &DocumentResourceLoader) {
        loader
            .request_client()
            .set_extra_http_headers(&self.extra_http_headers);
        loader
            .request_client()
            .set_network_offline(self.network_offline);
        loader
            .request_client()
            .set_blocked_url_patterns(&self.blocked_url_patterns);
    }

    fn bind_document_object_url_access(
        &mut self,
        loader: &mut DocumentResourceLoader,
        scope: OwnerDispatchScope,
    ) {
        if let Some(key) = crate::blob::ObjectUrlAccessKey::for_window(self, scope) {
            loader.bind_object_url_access_key(key);
        }
    }

    /// Registers the exact resource authority of the initial committed main
    /// Document.
    pub(crate) fn register_main_document_resource_loader(
        &mut self,
        loader: &DocumentResourceLoader,
    ) {
        let loader = loader.clone();
        loader.set_client_security_policy(
            crate::types::SubresourcePolicyContext::from_document_policy(
                self.document_policy_container(),
            ),
        );
        // Initial Window reuse installs a new Document authority in an
        // existing host. Its target policy must replace the retired binding;
        // a transport-only replacement instead retains the same policy.
        self.page_network_policy = loader.request_client().page_network_policy().clone();
        self.apply_page_network_policy_to_document_loader(&loader);
        let owner = self
            .current_main_document_task_owner()
            .expect("main Document must have an owner before its resource loader is installed");
        let owner = crate::native_bridge::WindowDocumentOwner::Frame(owner);
        loader.bind_resource_output(
            self.resource_network_output.clone(),
            self.native_interception_context(),
            None,
        );
        self.document_resource_loaders.register(owner, loader);
        // The origin of the Window is that of its registered loader.
        self.refresh_main_document_object_url_access();
        let runtime = unsafe { &mut *self.document_runtime };
        runtime.bind_document_resource_loader(self.document_resource_loaders.clone(), owner);
        runtime.invalidate_document_cookie_cache();
    }

    /// Navigation can finalize the sandbox after creating the initial loader.
    /// Only future requests should use the final Document's storage key and
    /// opaque origin.
    pub(crate) fn refresh_main_document_object_url_access(&mut self) {
        let Some(mut loader) = self.current_main_document_resource_loader() else {
            return;
        };
        self.bind_document_object_url_access(&mut loader, OwnerDispatchScope::Top);
        self.document_resource_loaders
            .replace_transport_view(loader.fetch_context().owner(), loader);
    }

    /// Replaces only the transport view of the already-registered main
    /// Document authority.
    pub(crate) fn replace_main_document_resource_transport(
        &mut self,
        loader: &DocumentResourceLoader,
    ) {
        let languages_changed =
            self.current_main_document_resource_loader()
                .is_some_and(|current| {
                    current.request_client().browser_identity().languages()
                        != loader.request_client().browser_identity().languages()
                });
        let loader = loader.clone();
        self.apply_page_network_policy_to_document_loader(&loader);
        let owner = self
            .current_main_document_task_owner()
            .expect("main Document must retain an owner while replacing its resource transport");
        self.document_resource_loaders.replace_transport_view(
            crate::native_bridge::WindowDocumentOwner::Frame(owner),
            loader,
        );
        self.invalidate_document_cookie_cache();
        if languages_changed {
            self.refresh_svg_language_conditions(self.document_handle());
        }
    }

    /// Installs the storage-partition and browsing-context Web Storage stores.
    ///
    /// These handles deliberately do not travel through `ResourceRequestClient`: network
    /// backend replacement must leave a live Document's storage identity
    /// untouched.
    pub(crate) fn set_web_storage_handles(&mut self, handles: &RendererWebStorageHandles) {
        let local = handles.local_storage();
        let session = handles.session_storage();
        if !std::sync::Arc::ptr_eq(&self.web_storage_store, &local)
            || !std::sync::Arc::ptr_eq(&self.session_storage_store, &session)
        {
            self.web_storage_areas.clear();
            self.storage_event_recipients.clear();
        }
        self.web_storage_store = local;
        self.session_storage_store = session;
        self.browser_context_runtime.track_web_storage(
            &self.web_storage_store,
            moli_web_storage::WebStorageAreaKind::Local,
        );
        self.browser_context_runtime.track_web_storage(
            &self.session_storage_store,
            moli_web_storage::WebStorageAreaKind::Session,
        );
        self.refresh_storage_event_recipients();
    }

    pub(crate) fn set_stored_document_start_scripts(
        &mut self,
        scripts: &[crate::DocumentStartScript],
    ) {
        self.stored_document_start_scripts = scripts.to_vec();
    }

    pub(crate) fn stored_default_document_start_scripts(&self) -> Vec<crate::DocumentStartScript> {
        self.stored_document_start_scripts
            .iter()
            .filter(|script| script.world_name.is_none())
            .cloned()
            .collect()
    }

    pub(crate) fn stored_document_start_scripts(&self) -> Vec<crate::DocumentStartScript> {
        self.stored_document_start_scripts.clone()
    }

    pub(crate) fn stored_default_native_runtime_binding_names(&self) -> Vec<String> {
        self.stored_runtime_bindings
            .iter()
            // Inspector installs session-owned bindings when each V8 context
            // is reported. Replacing them with a native callback would lose
            // the registering sessions and their context filters.
            .filter(|binding| {
                binding.devtools_session.is_none() && binding.execution_context_name.is_none()
            })
            .map(|binding| binding.name.clone())
            .collect()
    }

    pub(crate) fn web_storage_store(&self) -> SharedWebStorageStore {
        self.web_storage_store.clone()
    }

    pub(crate) fn session_storage_store(&self) -> SharedWebStorageStore {
        self.session_storage_store.clone()
    }

    pub(crate) fn set_indexed_db_manager(&mut self, manager: Option<WeakIndexedDbManager>) {
        self.indexed_db_manager = manager;
    }

    pub(crate) fn indexed_db_manager(&self) -> Option<WeakIndexedDbManager> {
        self.indexed_db_manager.clone()
    }

    pub(crate) fn set_storage_bucket_store(&mut self, store: Option<SharedStorageBucketStore>) {
        self.storage_bucket_store = store;
    }

    pub(crate) fn storage_bucket_store(&self) -> Option<SharedStorageBucketStore> {
        self.storage_bucket_store.clone()
    }

    pub(crate) fn document_resource_loader_for_owner(
        &self,
        owner: crate::frame_owner_model::FrameDocumentTaskOwner,
    ) -> Option<DocumentResourceLoader> {
        self.document_resource_loaders
            .get(crate::native_bridge::WindowDocumentOwner::Frame(owner))
    }

    pub(crate) fn current_main_document_resource_loader(&self) -> Option<DocumentResourceLoader> {
        self.document_resource_loader_for_owner(self.current_main_document_task_owner()?)
    }

    pub(crate) fn document_resource_loader_for_window_owner(
        &self,
        owner: crate::native_bridge::WindowDocumentOwner,
    ) -> Option<DocumentResourceLoader> {
        self.document_resource_loaders.get(owner)
    }

    pub(super) fn record_document_unload_timing(
        &self,
        owner: crate::native_bridge::WindowDocumentOwner,
    ) {
        // Lifecycle callbacks can replace a document. Only the retiring owner
        // may contribute a mark to its successor's navigation entry.
        let Some(target) = self.window_document_task_target_for_owner(owner) else {
            return;
        };
        if let Some(loader) = self.document_resource_loader_for_window_owner(owner)
            && let Some(origin) = self.window_message_source_security(target.dispatch_scope())
        {
            loader.record_document_unload_timing(
                crate::network::context::DocumentUnloadTiming::now(origin),
            );
        }
    }

    pub(crate) fn document_resource_loader_for_dispatch_scope(
        &self,
        dispatch_scope: crate::native_bridge::OwnerDispatchScope,
    ) -> Option<DocumentResourceLoader> {
        let target = self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)?;
        self.document_resource_loader_for_window_owner(target.owner())
    }

    pub(crate) fn document_referrer_for_document_handle(&self, document: DomHandle) -> &str {
        if document == self.document_handle() {
            return &self.document_policy_container().document_referrer;
        }
        self.child_browsing_context_referrer_for_document_handle(document)
            .or_else(|| self.lightweight_popup_referrer_for_document_handle(document))
            .unwrap_or("")
    }

    pub(crate) fn document_referrer_source_url_for_dispatch_scope(
        &self,
        dispatch_scope: crate::native_bridge::OwnerDispatchScope,
    ) -> Option<url::Url> {
        let mut document = match dispatch_scope {
            OwnerDispatchScope::Top => self.document_handle(),
            OwnerDispatchScope::Child(handle) => {
                self.child_browsing_context_document_handle(handle)?
            }
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                self.lightweight_popup_document_handle(popup_id)?
            }
        };
        loop {
            let url = self.document_url_for_handle(document);
            if url.scheme() != "about" || url.path() != "srcdoc" {
                return Some(url);
            }
            // Srcdoc uses its containing Document's URL, repeating for nested
            // srcdoc. Its own base URL still belongs to URL resolution only.
            let frame = self.child_browsing_context_handle_for_stored_document(document)?;
            document = self.dom_host().node(frame).and_then(Node::owner_document)?;
        }
    }

    pub(crate) fn subresource_request_environment(
        &self,
        loader: &DocumentResourceLoader,
        dispatch_scope: crate::native_bridge::OwnerDispatchScope,
    ) -> Option<crate::network::context::SubresourceRequestEnvironment> {
        let context = loader.fetch_context();
        let target = self.current_window_document_task_target_for_dispatch_scope(dispatch_scope)?;
        if target.owner() != context.owner() {
            return None;
        }
        let (document, frame_id) = match dispatch_scope {
            OwnerDispatchScope::Top => (self.document_handle(), None),
            OwnerDispatchScope::Child(handle) => (
                self.child_browsing_context_document_handle(handle)?,
                Some(self.frame_owner_current_child_snapshot(handle)?.frame_id.0),
            ),
            OwnerDispatchScope::LightweightPopup(popup_id) => {
                (self.lightweight_popup_document_handle(popup_id)?, None)
            }
        };
        let base_url = self
            .dom_host()
            .document_base_url_for_handle(document)
            .unwrap_or_else(|| context.base_url().clone());
        Some(context.subresource_environment(base_url, frame_id))
    }

    pub(crate) fn document_client_referrer_source(
        &self,
        mut owner: crate::native_bridge::OwnerDispatchScope,
    ) -> Option<url::Url> {
        use super::{OwnerDispatchScope, WindowAccessOrigin};
        if matches!(
            self.window_access_origin_for_dispatch_scope(owner)?,
            WindowAccessOrigin::Opaque { .. }
        ) {
            return None;
        }
        // Referrer Policy follows srcdoc containers, not inherited base URLs.
        // Keep this separate from the captured origin and cookie initiator.
        for _ in 0..=self.child_browsing_contexts.len() {
            let document = match owner {
                OwnerDispatchScope::Top => self.document_handle(),
                OwnerDispatchScope::LightweightPopup(popup_id) => {
                    self.lightweight_popup_document_handle(popup_id)?
                }
                OwnerDispatchScope::Child(handle) => {
                    let document = self.child_browsing_context_document_handle(handle)?;
                    let url = self.dom_host().document_url_for_handle(document)?;
                    // A javascript: replacement retains the Document URL even
                    // though its navigation bootstrap is no longer Srcdoc.
                    if moli_url::is_about_srcdoc(url) {
                        owner = self.owner_dispatch_scope_for_node(handle)?;
                        continue;
                    }
                    document
                }
            };
            return self.dom_host().document_url_for_handle(document).cloned();
        }
        None
    }

    /// Chromium restricts mixed content using the current and top frame's
    /// origin/precursor protocol, independently of SecureContext exposure.
    pub(crate) fn window_has_https_state(&self, mut owner: OwnerDispatchScope) -> bool {
        loop {
            let document = match owner {
                OwnerDispatchScope::Top => Some(self.document_handle()),
                OwnerDispatchScope::Child(handle) => {
                    self.child_browsing_context_document_handle(handle)
                }
                OwnerDispatchScope::LightweightPopup(id) => {
                    self.lightweight_popup_document_handle(id)
                }
            };
            let Some(document) = document else {
                return false;
            };
            let url = self.document_url_for_handle(document);
            if url.scheme() == "https"
                || (url.scheme() == "blob"
                    && url.origin().ascii_serialization().starts_with("https://"))
                || self
                    .window_access_origin_for_dispatch_scope(owner)
                    .is_some_and(|origin| {
                        matches!(origin,
                        super::window_security_tokens::WindowAccessOrigin::Tuple { scheme, .. }
                        if scheme == "https")
                    })
            {
                return true;
            }
            if (moli_url::is_about_blank(&url) || moli_url::is_about_srcdoc(&url))
                && let OwnerDispatchScope::Child(handle) = owner
                && let Some(parent) = self.owner_dispatch_scope_for_node(handle)
                && parent != owner
            {
                owner = parent;
                continue;
            }
            return false;
        }
    }

    pub(crate) fn window_mixed_content_policy(
        &self,
        owner: OwnerDispatchScope,
    ) -> moli_fetch::RequestMixedContentPolicy {
        if self.window_has_https_state(owner) {
            return moli_fetch::RequestMixedContentPolicy::Block;
        }
        let mut top = owner;
        while let OwnerDispatchScope::Child(handle) = top {
            let Some(parent) = self.owner_dispatch_scope_for_node(handle) else {
                break;
            };
            if parent == top {
                break;
            }
            top = parent;
        }
        if self.window_has_https_state(top) {
            moli_fetch::RequestMixedContentPolicy::Block
        } else {
            moli_fetch::RequestMixedContentPolicy::Allow
        }
    }

    pub(crate) fn parent_document_resource_loader_for_child_context(
        &self,
        handle: DomHandle,
    ) -> Option<DocumentResourceLoader> {
        match self.child_browsing_context_parent_handle(handle) {
            Some(parent) => {
                let owner = self.current_child_document_task_owner(parent)?;
                self.document_resource_loader_for_owner(owner)
            }
            None => self.current_main_document_resource_loader(),
        }
    }

    /// Registers the one resource authority owned by a committed Document.
    ///
    /// Callers must choose a navigation seed or an exact inherited authority
    /// before entering this boundary. There is deliberately no ambient loader
    /// fallback: using the wrong generation here would let later subresources
    /// escape the committed Document's policy and lifecycle.
    pub(crate) fn register_committed_document_resource_loader(
        &mut self,
        context: crate::network::context::DocumentFetchContext,
        source: crate::network::context::DocumentResourceAuthoritySource,
        policy_context: crate::types::SubresourcePolicyContext,
    ) -> DocumentResourceLoader {
        let document_loader = DocumentResourceLoader::for_committed_document(context, source);
        document_loader.set_client_security_policy(policy_context);
        self.register_document_resource_loader(document_loader)
    }

    fn register_document_resource_loader(
        &mut self,
        mut document_loader: DocumentResourceLoader,
    ) -> DocumentResourceLoader {
        let owner = document_loader.fetch_context().owner();
        let scope = match owner {
            WindowDocumentOwner::LightweightPopup(popup) => self
                .lightweight_popup_document_owner_is_current(popup)
                .then_some(OwnerDispatchScope::LightweightPopup(popup.popup_id())),
            WindowDocumentOwner::Frame(frame)
                if self.current_main_document_task_owner() == Some(frame) =>
            {
                Some(OwnerDispatchScope::Top)
            }
            WindowDocumentOwner::Frame(frame) => self
                .frame_owner_store
                .current_child_document_task_target(frame.document_owner())
                .filter(|(_, current)| *current == frame)
                .map(|(handle, _)| OwnerDispatchScope::Child(handle)),
        };
        if let Some(scope) = scope {
            self.bind_document_object_url_access(&mut document_loader, scope);
        }
        let frame_id = scope
            .and_then(OwnerDispatchScope::child_window)
            .and_then(|handle| self.frame_owner_frame_id_for_child_handle(handle))
            .map(|id| id.0);
        document_loader.bind_resource_output(
            self.resource_network_output.clone(),
            self.native_interception_context(),
            frame_id,
        );
        self.document_resource_loaders
            .register(owner, document_loader.clone());
        document_loader
    }

    pub(crate) fn retire_document_resource_loader(
        &mut self,
        owner: crate::native_bridge::WindowDocumentOwner,
    ) -> Option<DocumentResourceLoader> {
        self.replace_animation_document_owner(owner, None);
        self.retire_document_resource_authority(owner)
    }

    fn retire_document_resource_authority(
        &mut self,
        owner: crate::native_bridge::WindowDocumentOwner,
    ) -> Option<DocumentResourceLoader> {
        let retired = self.document_resource_loaders.retire(owner)?;
        let registry_id = retired.load_diagnostics().registry_id;
        let (aborted, detached_keepalive) =
            self.retire_document_resource_load_consumers(registry_id);
        tracing::debug!(
            ?owner,
            registry_id,
            aborted,
            detached_keepalive,
            "retired committed Document resource authority and its consumers"
        );
        Some(retired)
    }

    pub(crate) fn retire_all_document_resource_loaders(&mut self) {
        if self.current_document_resource_loader().is_some() {
            self.invalidate_document_cookie_cache();
        }
        self.webtransport_tasks.retain(|_| false);
        let retired = self.document_resource_loaders.retire_all();
        for loader in retired {
            let registry_id = loader.load_diagnostics().registry_id;
            let _ = self.retire_document_resource_load_consumers(registry_id);
        }
    }

    /// Replaces a Document authority while preserving its LocalWindow loads.
    ///
    /// `document.open()` replaces Moli's exact Document owner but
    /// does not abort an otherwise non-navigating Document's active Fetch,
    /// XHR, image, or WebSocket work. Existing leases move to the replacement
    /// lifecycle registry while retaining their captured request clients and
    /// policy snapshots. Only newly-created loads use the replacement
    /// Document context.
    pub(crate) fn replace_document_resource_loader_for_document_open(
        &mut self,
        retired_owner: crate::native_bridge::WindowDocumentOwner,
        context: crate::network::context::DocumentFetchContext,
        source: crate::network::context::DocumentResourceAuthoritySource,
    ) -> DocumentResourceLoader {
        assert_ne!(
            retired_owner,
            context.owner(),
            "a Document owner transition must allocate a new generation"
        );
        let current_owner = context.owner();
        let retired = self
            .document_resource_loaders
            .get(retired_owner)
            .expect("document.open() requires its exact source resource authority");
        // Parser source loads belong to the discarded parser, unlike Window
        // Fetch/XHR consumers that survive document.open(). Cancel them before
        // transferring the surviving loads to the replacement registry.
        retired.cancel_document_loads();
        let replacement = DocumentResourceLoader::for_document_open(context, source, &retired);
        let replacement = self.register_document_resource_loader(replacement);
        let transferred_loads = retired.transfer_existing_loads_to(&replacement);
        self.retire_document_resource_authority(retired_owner)
            .expect("a committed Document transition must retire its exact resource authority");
        tracing::debug!(
            ?retired_owner,
            ?current_owner,
            transferred_loads,
            "transferred existing LocalWindow loads across document.open()"
        );
        replacement
    }

    pub(crate) fn replace_main_document_resource_loader(
        &mut self,
        transition: crate::frame_owner_model::MainDocumentOwnerTransition,
    ) {
        let retired_owner =
            crate::native_bridge::WindowDocumentOwner::Frame(transition.retired_owner());
        let current = self
            .document_resource_loaders
            .get(retired_owner)
            .expect("document.open() requires its exact source resource authority");
        let document_url = self.document_url().clone();
        let base_url = self.document_base_url_for_handle(self.document_handle());
        let context = current.fetch_context().for_document_open(
            crate::native_bridge::WindowDocumentOwner::Frame(transition.current_owner()),
            document_url,
            base_url,
        );
        self.replace_document_resource_loader_for_document_open(
            retired_owner,
            context,
            crate::network::context::DocumentResourceAuthoritySource::Inherited(current),
        );
        unsafe { &mut *self.document_runtime }.bind_document_resource_loader(
            self.document_resource_loaders.clone(),
            crate::native_bridge::WindowDocumentOwner::Frame(transition.current_owner()),
        );
    }

    pub(crate) fn set_wpt_extensions_enabled(&mut self, enabled: bool) {
        self.wpt_extensions_enabled = enabled;
    }

    #[cfg(feature = "wpt-extensions")]
    pub(crate) fn wpt_extensions_enabled(&self) -> bool {
        self.wpt_extensions_enabled
    }

    #[cfg(feature = "wpt-extensions")]
    pub(crate) fn delete_all_cookies_for_wpt(
        &mut self,
    ) -> Result<(), moli_cookie_jar::CookieStoreError> {
        if let Some(resource_loader) = self.current_main_document_resource_loader() {
            resource_loader
                .request_client()
                .cookie_store()
                .lock()?
                .clear();
        }
        Ok(())
    }

    pub(crate) fn set_extra_http_headers(&mut self, headers: &moli_fetch::RequestHeaders) {
        self.extra_http_headers = headers.clone();
        if let Some(resource_loader) = self.current_main_document_resource_loader() {
            resource_loader
                .request_client()
                .set_extra_http_headers(headers);
        }
        for worker in self.workers.values() {
            if let super::workers::WorkerExecutionState::Running { handle } = &worker.execution {
                handle.set_extra_http_headers(headers);
            }
        }
    }

    pub(crate) fn extra_http_headers(&self) -> &moli_fetch::RequestHeaders {
        &self.extra_http_headers
    }

    pub(crate) fn set_permission_overrides(
        &mut self,
        overrides: &[crate::protocol_types::PermissionOverrideRegistration],
    ) {
        self.permission_overrides = overrides.to_vec();
    }

    pub(crate) fn permission_overrides(
        &self,
    ) -> &[crate::protocol_types::PermissionOverrideRegistration] {
        &self.permission_overrides
    }

    pub(crate) fn set_idle_override(
        &mut self,
        idle_override: Option<crate::protocol_types::EmulatedIdleOverride>,
    ) {
        self.idle_override = idle_override;
    }

    pub(crate) fn idle_override(&self) -> Option<crate::protocol_types::EmulatedIdleOverride> {
        self.idle_override
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn replace_current_input_event(
        &mut self,
        event: Option<crate::native_bridge::CurrentInputEvent>,
    ) -> Option<crate::native_bridge::CurrentInputEvent> {
        std::mem::replace(&mut self.current_input_event, event)
    }

    pub(crate) fn current_input_event(&self) -> Option<crate::native_bridge::CurrentInputEvent> {
        self.current_input_event
    }

    pub(crate) fn begin_webdriver_bidi_file_prompt_handler(&mut self, handler: &str) {
        self.webdriver_bidi_file_prompt_handler_stack
            .push(handler.to_owned());
    }

    pub(crate) fn end_webdriver_bidi_file_prompt_handler(&mut self) {
        self.webdriver_bidi_file_prompt_handler_stack.pop();
    }

    pub(crate) fn webdriver_bidi_should_auto_cancel_file_chooser(&self) -> bool {
        matches!(
            self.webdriver_bidi_file_prompt_handler_stack
                .last()
                .map(String::as_str),
            Some("accept" | "dismiss")
        )
    }

    pub(crate) fn note_text_scale_meta_change(&mut self) {
        self.sample_media_queries(None);
    }

    pub(crate) fn set_emulated_media(
        &mut self,
        overrides: &crate::protocol_types::EmulatedMediaOverrides,
    ) {
        let changed = self.emulated_media() != overrides;
        if changed {
            self.invalidate_layout_inputs(LayoutInputChange::StyleEnvironment);
        }
        unsafe { &mut *self.document_runtime }.set_emulated_media(overrides);
        self.page_network_policy
            .set_prefers_dark_color_scheme(overrides.color_scheme.as_deref() == Some("dark"));
        if changed {
            self.sample_media_queries(None);
        }
    }

    pub(crate) fn emulated_media(&self) -> &crate::protocol_types::EmulatedMediaOverrides {
        unsafe { &*self.document_runtime }.emulated_media()
    }

    /// Initial setup must not queue a resize for future listeners.
    pub(crate) fn install_viewport_surface(
        &mut self,
        surface: Option<crate::protocol_types::ViewportSurface>,
    ) {
        self.invalidate_layout_inputs(LayoutInputChange::StyleEnvironment);
        unsafe { &mut *self.document_runtime }.set_viewport_surface(surface);
    }

    pub(crate) fn set_viewport_surface(
        &mut self,
        surface: Option<crate::protocol_types::ViewportSurface>,
    ) -> bool {
        let configured = self.configured_viewport_surface();
        if configured == surface {
            return false;
        }
        let previous = self.viewport_surface();
        let orientation_only = configured.zip(surface).is_some_and(|(mut before, after)| {
            before.screen_orientation = after.screen_orientation;
            before == after
        });
        if previous.unwrap_or_default().screen_orientation
            != surface.unwrap_or_default().screen_orientation
        {
            self.queue_non_layout_environment_change();
        }
        let children = self.snapshot_child_viewports();
        if orientation_only {
            unsafe { &mut *self.document_runtime }.set_viewport_surface(surface);
        } else {
            self.install_viewport_surface(surface);
        }
        #[cfg(feature = "molio")]
        self.constrain_pinch_zoom();
        self.sample_root_viewport_change(previous, children);
        true
    }

    pub(crate) fn refresh_mobile_viewport_after_mutation(
        &mut self,
        effects: &crate::dom::native::DomMutationEffects,
    ) {
        let Some(surface) =
            (unsafe { &*self.document_runtime }).mobile_viewport_surface_after_mutation(effects)
        else {
            return;
        };
        let previous = self.viewport_surface();
        if previous == Some(surface) {
            return;
        }
        let children = self.snapshot_child_viewports();
        self.invalidate_layout_inputs(LayoutInputChange::StyleEnvironment);
        unsafe { &*self.document_runtime }.set_resolved_viewport_surface(Some(surface));
        self.sample_root_viewport_change(previous, children);
    }

    pub(crate) fn style_viewport(&self) -> StyleViewport {
        unsafe { &*self.document_runtime }.style_viewport()
    }

    pub(crate) fn viewport_surface(&self) -> Option<crate::protocol_types::ViewportSurface> {
        unsafe { &*self.document_runtime }.viewport_surface()
    }

    pub(crate) fn configured_viewport_surface(
        &self,
    ) -> Option<crate::protocol_types::ViewportSurface> {
        unsafe { &*self.document_runtime }.configured_viewport_surface()
    }

    pub(crate) fn document_base_url_for_handle(&self, document: DomHandle) -> url::Url {
        self.dom_host()
            .document_base_url_for_handle(document)
            .unwrap_or_else(|| self.document_url().clone())
    }

    pub(crate) fn document_url_for_handle(&self, document: DomHandle) -> url::Url {
        self.dom_host()
            .document_url_for_handle(document)
            .cloned()
            .unwrap_or_else(|| self.document_url().clone())
    }

    pub(crate) fn document_ready_state_for_handle(&self, document: DomHandle) -> String {
        self.dom_host()
            .document_ready_state_for_handle(document)
            .unwrap_or_else(|| self.document_ready_state())
            .as_str()
            .to_owned()
    }

    pub(crate) fn element_inline_style_base_url(&self, handle: DomHandle) -> url::Url {
        let document = if self.dom_host().node(handle).is_some_and(Node::is_document) {
            Some(handle)
        } else {
            self.dom_host().node(handle).and_then(Node::owner_document)
        };
        document
            .map(|document| self.document_base_url_for_handle(document))
            .unwrap_or_else(|| self.document_url().clone())
    }

    pub(crate) fn set_document_adopted_style_sheet_installations(
        &mut self,
        document: DomHandle,
        installations: Vec<AdoptedStyleSheetInstallation>,
    ) {
        if self
            .style_engine
            .set_document_adopted_style_sheet_installations(document, installations)
        {
            self.request_realtime_rendering_opportunity();
        }
    }

    pub(crate) fn adopted_style_sheet_sources_for_document(
        &self,
        document: DomHandle,
    ) -> Vec<StyloStylesheetSource> {
        self.style_engine
            .adopted_style_sheet_sources_for_document(document)
    }

    pub(crate) fn document_has_adopted_style_sheet_sources(&self, document: DomHandle) -> bool {
        self.style_engine
            .document_has_adopted_style_sheet_sources(document)
    }

    pub(crate) fn has_author_white_space(
        &self,
        values: &style::properties::ComputedValues,
    ) -> bool {
        use style::properties::{LonghandId, PropertyDeclarationId};
        use style::rule_tree::CascadeOrigin;

        let lock = self.style_engine.author_shared_lock();
        let guard = lock.read();
        values.rules().self_and_ancestors().any(|rule| {
            let level = rule.cascade_level();
            level.origin() == CascadeOrigin::Author
                && rule.style_source().is_some_and(|source| {
                    let declarations = source.read(&guard);
                    [LonghandId::WhiteSpaceCollapse, LonghandId::TextWrapMode]
                        .into_iter()
                        .any(|id| {
                            declarations
                                .get(PropertyDeclarationId::Longhand(id))
                                .is_some_and(|(_, importance)| {
                                    importance.important() == level.is_important()
                                })
                        })
                })
        })
    }

    pub(crate) fn document_has_style_state(&self, document: DomHandle) -> bool {
        self.style_engine.document_has_style_state(document)
    }

    pub(crate) fn document_style_input_generations(
        &self,
        mut document: DomHandle,
    ) -> Vec<(DomHandle, u64, u64)> {
        // An embedding element's computed size can change through ancestor
        // CSSOM alone, without changing the child DOM or visual generation.
        let mut documents = Vec::new();
        while !documents.contains(&document) {
            documents.push(document);
            let Some(parent) = self
                .child_browsing_context_host_for_document_handle(document)
                .and_then(|frame| self.dom_host().owner_document_handle(frame))
            else {
                break;
            };
            document = parent;
        }
        self.style_engine.visual_style_input_generations(documents)
    }

    /// Initialize sources when taking ownership of an already constructed DOM.
    /// Ordinary reads and synchronization only install lifecycle-prepared sources.
    pub(crate) fn initialize_style_element_sources_for_document(&mut self, document: DomHandle) {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .initialize_style_element_sources_with_host(unsafe { &*dom_host }, document);
        self.install_prepared_style_sheets_for_document(document);
    }

    pub(crate) fn apply_stylesheet_owner_changes(&mut self, changes: &[DomStylesheetOwnerChange]) {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .apply_stylesheet_owner_changes_with_host(unsafe { &*dom_host }, changes);
        let mut owners = Vec::new();
        let mut attribute_owners = Vec::new();
        let mut linked_attribute_owners = Vec::new();
        for change in changes {
            if change.preserves_owner_state() {
                continue;
            }
            let owner = change.owner();
            if unsafe { &*dom_host }.is_inline_style_sheet_owner(owner) && !owners.contains(&owner)
            {
                owners.push(owner);
            }
            if unsafe { &*dom_host }.is_inline_style_sheet_owner(owner)
                && matches!(
                    change.kind(),
                    DomStylesheetOwnerChangeKind::Attribute {
                        namespace: None,
                        local_name,
                    } if local_name == "media"
                )
                && !attribute_owners.contains(&owner)
            {
                attribute_owners.push(owner);
            }
            if unsafe { &*dom_host }.is_html_element_named(owner, "link")
                && matches!(
                    change.kind(),
                    DomStylesheetOwnerChangeKind::Attribute {
                        namespace: None,
                        local_name,
                    } if local_name == "media"
                )
                && !linked_attribute_owners.contains(&owner)
            {
                linked_attribute_owners.push(owner);
            }
        }
        for owner in owners {
            self.install_owner_live_stylesheet(owner);
        }
        for owner in attribute_owners {
            self.refresh_owner_live_stylesheet_attributes(owner);
        }
        for owner in linked_attribute_owners {
            self.refresh_linked_live_stylesheet_attributes(owner);
        }
    }

    pub(crate) fn install_prepared_style_sheets_for_document(&mut self, document: DomHandle) {
        let owners = {
            let host = self.dom_host();
            let mut owners = Vec::new();
            for (_, candidate_handles) in host
                .stylesheet_candidate_tree_scope_snapshots_for_document(document)
                .iter()
            {
                owners.extend(
                    candidate_handles
                        .iter()
                        .copied()
                        .filter(|owner| host.is_inline_style_sheet_owner(*owner)),
                );
            }
            owners
        };
        for owner in owners {
            self.install_owner_live_stylesheet(owner);
        }
    }

    pub(crate) fn sync_pending_document_style_sources(&mut self) {
        let pending = {
            let runtime: &mut DocumentRuntime = self;
            runtime.take_style_source_document_sync_pending()
        };
        if pending {
            self.install_prepared_style_sheets_for_document(self.document_handle());
        }
    }

    pub(crate) fn take_pending_main_document_owner_transitions(
        &mut self,
    ) -> Vec<crate::frame_owner_model::MainDocumentOwnerTransition> {
        self.frame_owner_store
            .take_pending_main_document_owner_transitions()
    }

    pub(crate) fn close_document(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
    ) {
        let foreign_action = self.foreign_document_replacement_action_snapshot(scope);
        self.close_root_document_parser_stream(scope, host_ptr);
        self.sync_pending_document_style_sources();
        self.publish_foreign_document_replacement_action(foreign_action);
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn owner_style_sheet_text(&self, owner: DomHandle) -> Option<String> {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .owner_style_sheet_text_with_host(unsafe { &*dom_host }, owner)
    }

    pub(crate) fn owner_style_sheet_source(
        &self,
        owner: DomHandle,
    ) -> Option<StyloStylesheetSource> {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .owner_style_sheet_source_with_host(unsafe { &*dom_host }, owner)
    }

    pub(crate) fn owner_live_stylesheet(
        &self,
        owner: DomHandle,
    ) -> Option<crate::live_stylesheet::LiveStylesheetRef> {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .owner_live_stylesheet_with_host(unsafe { &*dom_host }, owner)
    }

    pub(crate) fn note_owner_live_stylesheet_mutation(
        &mut self,
        owner: DomHandle,
        stylesheet_id: crate::live_stylesheet::StylesheetId,
    ) -> bool {
        let dom_host = self.dom_host() as *const _;
        if self.style_engine.refresh_owner_live_stylesheet_with_host(
            unsafe { &*dom_host },
            owner,
            stylesheet_id,
        ) {
            self.request_realtime_rendering_opportunity();
            let host_ptr = self as *mut Self;
            unsafe { &mut *self.document_runtime }
                .apply_inline_cssom_source_change(host_ptr, owner);
            self.queue_animation_transition_scan_for_style_invalidation();
            return true;
        }
        if self.style_engine.refresh_linked_live_stylesheet_with_host(
            unsafe { &*dom_host },
            owner,
            stylesheet_id,
        ) {
            self.request_realtime_rendering_opportunity();
            self.clear_layout_rect_cache();
            self.queue_stylesheet_source_css_projection(owner);
            let host_ptr = self as *mut Self;
            unsafe { &mut *self.document_runtime }
                .apply_linked_cssom_source_change(host_ptr, owner);
            self.queue_animation_transition_scan_for_style_invalidation();
            return true;
        }
        false
    }

    pub(crate) fn note_preferred_stylesheet_set_change(&mut self, document: DomHandle) {
        self.style_engine
            .mark_document_stylesheet_set_dirty(document);
        self.request_realtime_rendering_opportunity();
        self.clear_layout_rect_cache();
    }

    pub(crate) fn note_owner_live_stylesheet_runtime_state_change(
        &mut self,
        owner: DomHandle,
        stylesheet_id: crate::live_stylesheet::StylesheetId,
    ) -> bool {
        let dom_host = self.dom_host() as *const _;
        let refreshed = self.style_engine.refresh_owner_live_stylesheet_with_host(
            unsafe { &*dom_host },
            owner,
            stylesheet_id,
        ) || self.style_engine.refresh_linked_live_stylesheet_with_host(
            unsafe { &*dom_host },
            owner,
            stylesheet_id,
        );
        if refreshed {
            self.request_realtime_rendering_opportunity();
            self.clear_layout_rect_cache();
            self.queue_animation_transition_scan_for_style_invalidation();
        }
        refreshed
    }

    pub(crate) fn owner_style_sheet_processing_source(
        &self,
        owner: DomHandle,
    ) -> Option<std::sync::Arc<crate::style_engine::OwnerStyleSheetSource>> {
        self.style_engine.owner_style_sheet_processing_source(owner)
    }

    pub(crate) fn stylesheet_owner_is_csp_blocked(&self, owner: DomHandle) -> bool {
        unsafe { &*self.document_runtime }.stylesheet_owner_is_csp_blocked(owner)
    }

    pub(crate) fn set_owner_style_sheet_csp_suppressed(
        &mut self,
        owner: DomHandle,
        suppressed: bool,
    ) -> bool {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .set_owner_style_sheet_csp_suppressed_with_host(
                unsafe { &*dom_host },
                owner,
                suppressed,
            )
    }

    fn initialize_linked_sheet_attributes(
        &self,
        owner: DomHandle,
        stylesheet: &crate::live_stylesheet::LiveStylesheet,
    ) {
        let Some(node) = self.dom_host().node(owner) else {
            return;
        };
        stylesheet.set_media_text(node.stylesheet_attribute("media").unwrap_or_default());
        let disabled = if let Some(pi) = node.as_processing_instruction() {
            pi.attribute("alternate") == Some("yes")
        } else {
            node.stylesheet_attribute("disabled").is_some()
        };
        stylesheet.set_disabled(disabled);
    }

    pub(crate) fn install_linked_stylesheet(
        &mut self,
        operation: crate::document_runtime::InstallLinkedStylesheet,
    ) {
        self.clear_layout_rect_cache();
        let (owner, request_url, prepared) = operation.into_parts();
        let live_stylesheet = if prepared.has_import_rules() {
            self.dom_host()
                .owner_document_handle(owner)
                .and_then(|document| {
                    self.create_live_stylesheet_from_parsed_source(document, prepared.source())
                })
        } else {
            let shared_contents = prepared.source().shared_initial_contents().expect(
                "no-import prepared linked stylesheet must retain its immutable parsed contents",
            );
            let stylesheet =
                self.create_live_stylesheet_from_shared_initial_contents(shared_contents);
            Some(stylesheet)
        };
        if let Some(stylesheet) = &live_stylesheet {
            self.initialize_linked_sheet_attributes(owner, stylesheet);
            stylesheet.set_origin_clean(prepared.source().origin_clean());
        }
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .install_linked_stylesheet_source_and_live_owner_with_host(
                unsafe { &*dom_host },
                owner,
                &request_url,
                prepared.source().clone(),
                live_stylesheet,
            );
        self.request_realtime_rendering_opportunity();
        self.queue_stylesheet_source_css_projection(owner);
    }

    pub(crate) fn linked_stylesheet_source_for_owner(
        &self,
        owner: DomHandle,
    ) -> Option<StyloStylesheetSource> {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .linked_stylesheet_source_for_owner_with_host(unsafe { &*dom_host }, owner)
    }

    pub(crate) fn linked_live_stylesheet(
        &self,
        owner: DomHandle,
    ) -> Option<crate::live_stylesheet::LiveStylesheetRef> {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .linked_live_stylesheet_with_host(unsafe { &*dom_host }, owner)
    }

    pub(crate) fn install_cached_linked_stylesheet_for_owner(
        &mut self,
        owner: DomHandle,
        request_url: &url::Url,
    ) -> bool {
        // A loaded owner keeps its current sheet until the successor fetch
        // settles. Parsed URL cache hydration must not replace it in advance.
        if self.linked_stylesheet_source_for_owner(owner).is_some() {
            return false;
        }
        // A URL-only parsed source has no proof for this link's integrity.
        // Admission through the stylesheet fetch cache can reuse only a terminal
        // validated with the same request options, including integrity metadata.
        if self
            .dom_host()
            .get_attribute(owner, "integrity")
            .is_some_and(|metadata| !metadata.is_empty())
        {
            return false;
        }
        let dom_host = self.dom_host() as *const _;
        let Some(source) = self.style_engine.cached_linked_stylesheet_source_with_host(
            unsafe { &*dom_host },
            owner,
            request_url,
        ) else {
            return false;
        };
        let live_stylesheet = source
            .shared_initial_contents()
            .map(|shared_contents| {
                self.create_live_stylesheet_from_shared_initial_contents(shared_contents)
            })
            .or_else(|| {
                self.dom_host()
                    .owner_document_handle(owner)
                    .and_then(|document| {
                        self.create_live_stylesheet_from_parsed_source(document, &source)
                    })
            });
        if let Some(stylesheet) = &live_stylesheet {
            self.initialize_linked_sheet_attributes(owner, stylesheet);
            stylesheet.set_origin_clean(source.origin_clean());
        }
        self.style_engine
            .install_linked_stylesheet_source_and_live_owner_with_host(
                unsafe { &*dom_host },
                owner,
                request_url,
                source,
                live_stylesheet,
            );
        self.request_realtime_rendering_opportunity();
        self.queue_stylesheet_source_css_projection(owner);
        true
    }

    pub(crate) fn stylesheet_font_faces_for_owner(
        &self,
        owner: DomHandle,
    ) -> Option<std::sync::Arc<[crate::style_engine::StylesheetFontFaceDescriptor]>> {
        if self.author_styles_disabled() {
            return None;
        }
        let dom_host = self.dom_host();
        let element = dom_host.node(owner).and_then(Node::as_element)?;
        if !dom_host.is_connected(owner)
            || dom_host.get_attribute(owner, "disabled").is_some()
            || !crate::style_engine::stylesheet_owner_type_is_supported(element)
        {
            return None;
        }
        if dom_host.is_inline_style_sheet_owner(owner) {
            return self
                .owner_style_sheet_processing_source(owner)
                .map(|source| source.font_faces());
        }
        if element.is_html_element("link") {
            return self
                .linked_stylesheet_source_for_owner(owner)
                .map(|source| source.font_faces());
        }
        None
    }

    pub(crate) fn set_shadow_root_adopted_style_sheet_installations(
        &mut self,
        root: DomHandle,
        installations: Vec<AdoptedStyleSheetInstallation>,
    ) {
        self.clear_layout_rect_cache();
        let dom_host = self.dom_host() as *const _;
        if self
            .style_engine
            .set_shadow_root_adopted_style_sheet_installations_with_host(
                unsafe { &*dom_host },
                root,
                installations,
            )
        {
            self.request_realtime_rendering_opportunity();
        }
    }

    pub(crate) fn shadow_root_adopted_style_sheet_sources(
        &self,
        root: DomHandle,
    ) -> Vec<StyloStylesheetSource> {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .shadow_root_adopted_style_sheet_sources_with_host(unsafe { &*dom_host }, root)
    }

    pub(crate) fn shadow_root_has_adopted_style_sheet_sources(&self, root: DomHandle) -> bool {
        self.style_engine
            .shadow_root_has_adopted_style_sheet_sources(self.dom_host(), root)
    }

    pub(crate) fn register_css_custom_property_for_document(
        &mut self,
        document: DomHandle,
        registration: CssCustomPropertyRegistration,
    ) -> style::stylist::RegisterCustomPropertyResult {
        let base_url = self.style_base_url_for_document(document);
        let result = self.style_engine.register_css_custom_property_for_document(
            document,
            registration,
            base_url,
        );
        if matches!(
            result,
            style::stylist::RegisterCustomPropertyResult::SuccessfullyRegistered
        ) {
            self.clear_layout_rect_cache();
            self.note_realtime_layout_input_change();
        }
        result
    }

    fn style_base_url_for_document(&self, document: DomHandle) -> url::Url {
        self.dom_host()
            .node(document)
            .and_then(Node::as_document)
            .map(|document_node| document_node.base_url().clone())
            .or_else(|| {
                (document == self.document_handle())
                    .then(|| self.dom_host().document_base_url())
                    .flatten()
            })
            .unwrap_or_else(|| self.document_url().clone())
    }

    #[cfg(test)]
    pub(crate) fn registered_css_custom_property_registration(
        &self,
        document: DomHandle,
        name: &str,
    ) -> Option<CssCustomPropertyRegistration> {
        self.style_engine
            .registered_css_custom_property_registration_for_document(document, name)
    }

    pub(crate) fn script_css_custom_property_registration_records(
        &self,
        document: DomHandle,
    ) -> Vec<crate::style_engine::CssCustomPropertyRegistrationRecord> {
        self.style_engine
            .script_css_custom_property_registration_records_for_document(document)
    }

    pub(crate) fn custom_property_scope(
        &self,
        handle: DomHandle,
        style: &style::properties::ComputedValues,
        property: &str,
    ) -> Option<DomHandle> {
        self.style_engine
            .custom_property_scope(self.dom_host(), handle, style, property)
    }

    pub(crate) fn retained_css_function_body(
        &self,
        document: DomHandle,
        shadow_scopes: &[DomHandle],
        name: &style::Atom,
    ) -> Option<crate::style_engine::CssFunctionBody> {
        self.style_engine
            .retained_css_function_body(document, shadow_scopes, name)
    }

    pub(crate) fn compute_css_function_body(
        &self,
        handle: DomHandle,
        caller_style: &style::properties::ComputedValues,
        caller_property: &style::Atom,
        invocation: style::properties::CustomFunctionInvocation<'_>,
    ) -> Option<Result<String, ()>> {
        self.style_engine.compute_css_function_body(
            self.dom_host(),
            handle,
            caller_style,
            caller_property,
            invocation,
        )
    }

    fn style_source_document_context(&self) -> OwnedStyleSourceDocumentContext {
        OwnedStyleSourceDocumentContext::new(self.document_handle()).with_child_documents(
            self.child_browsing_context_document_handles
                .values()
                .copied(),
        )
    }

    pub(crate) fn style_source_document_context_for_read_document(
        &self,
        read_document: DomHandle,
    ) -> OwnedStyleSourceDocumentContext {
        if read_document != self.document_handle()
            && self
                .lightweight_popup_id_for_document_handle(read_document)
                .is_some()
        {
            return OwnedStyleSourceDocumentContext::new(read_document);
        }
        self.style_source_document_context()
    }

    #[cfg(test)]
    pub(crate) fn drain_pending_style_invalidations_for_document_for_test(
        &self,
        document: DomHandle,
    ) {
        self.style_engine
            .drain_pending_style_invalidations_for_document_for_test(self.dom_host(), document);
    }

    pub(crate) fn drain_pending_style_invalidations_for_computed_style_read(&self) {
        let document_context = self.style_source_document_context();
        self.style_engine
            .drain_pending_style_invalidations_for_computed_style_read_with_document_context(
                self.dom_host(),
                self.document_handle(),
                document_context.as_ref(),
            );
    }

    pub(crate) fn drain_pending_style_invalidations_for_computed_style_read_for_document(
        &self,
        read_document: DomHandle,
    ) {
        let document_context = self.style_source_document_context_for_read_document(read_document);
        self.style_engine
            .drain_pending_style_invalidations_for_computed_style_read_with_document_context(
                self.dom_host(),
                read_document,
                document_context.as_ref(),
            );
    }

    pub(crate) fn drain_pending_style_invalidations_for_turn_exit(
        &self,
        boundary: crate::style_engine::StyleInvalidationTurnExitBoundary,
    ) {
        let document_context = self.style_source_document_context();
        self.style_engine
            .drain_pending_style_invalidations_for_turn_exit_with_document_context(
                self.dom_host(),
                document_context.as_ref(),
                boundary,
            );
        self.clear_layout_rect_cache();
    }

    /// Epochs only increase within a frame chain. An adopted element can
    /// switch to an unrelated chain with the same sum, so keep its owner too.
    pub(crate) fn style_target_context_key(&self, handle: DomHandle) -> (DomHandle, u64) {
        let owner = self
            .dom_host()
            .owner_document_handle(handle)
            .unwrap_or_else(|| self.document_handle());
        let mut document = owner;
        let mut epoch = 0u64;
        loop {
            epoch = epoch.saturating_add(
                self.style_engine
                    .target_context_epoch_for_document(document),
            );
            let Some(frame) = self.child_browsing_context_host_for_document_handle(document) else {
                break;
            };
            match self.dom_host().owner_document_handle(frame) {
                Some(parent) if parent != document => document = parent,
                _ => break,
            }
        }
        (owner, epoch)
    }

    pub(crate) fn computed_style_cache_generation_for_document(&self, document: DomHandle) -> u64 {
        self.style_engine
            .computed_cache_generation_for_document(document)
    }

    pub(crate) fn retire_computed_style_for_inactive_handle(&self, handle: DomHandle) {
        self.style_engine
            .retire_computed_style_for_inactive_handle(self.dom_host(), handle);
    }

    pub(crate) fn stylesheet_resource_snapshot_for_document(
        &self,
        document: DomHandle,
    ) -> Option<StylesheetResourceSnapshot> {
        self.style_engine
            .stylesheet_resource_snapshot_for_document(document)
    }

    #[cfg(test)]
    pub(crate) fn computed_style_cache_generation_for_document_for_test(
        &self,
        document: DomHandle,
    ) -> u64 {
        self.style_engine
            .computed_cache_generation_for_document_for_test(document)
    }

    #[cfg(debug_assertions)]
    pub(crate) fn computed_style_observation_input_epochs(
        &self,
        document: DomHandle,
        tree_scope_versions: crate::style_engine::StyleTreeScopeVersions,
    ) -> crate::style_engine::ComputedStyleObservationInputEpochs {
        self.style_engine.computed_style_observation_input_epochs(
            self.computed_style_observation_dependency_documents(document),
            self.dom_host().dom_version(),
            self.style_viewport_generation(),
            tree_scope_versions,
        )
    }

    #[cfg(debug_assertions)]
    pub(crate) fn complete_computed_style_observation(
        &self,
        document: DomHandle,
        input_epochs_before_read: &crate::style_engine::ComputedStyleObservationInputEpochs,
    ) {
        let tree_scope_versions =
            crate::style_engine::StyleTreeScopeVersions::current(self.dom_host(), Some(document));
        let input_epochs_after_read =
            self.computed_style_observation_input_epochs(document, tree_scope_versions);
        self.style_engine.complete_computed_style_observation(
            document,
            input_epochs_before_read,
            input_epochs_after_read,
        );
    }

    #[cfg(debug_assertions)]
    fn computed_style_observation_dependency_documents(
        &self,
        document: DomHandle,
    ) -> Vec<DomHandle> {
        let mut documents = Vec::new();
        let mut current = Some(document);
        while let Some(candidate) = current {
            if documents.contains(&candidate) {
                break;
            }
            documents.push(candidate);
            if candidate == self.document_handle() {
                break;
            }
            current = self
                .child_browsing_context_host_for_document_handle(candidate)
                .and_then(|frame| self.dom_host().owner_document_handle(frame));
        }
        documents
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn completed_style_observation_stability_check_count_for_document_for_test(
        &self,
        document: DomHandle,
    ) -> u64 {
        self.style_engine
            .completed_style_observation_stability_check_count_for_document_for_test(document)
    }

    #[cfg(test)]
    pub(crate) fn note_style_world_update_materialization_for_test(&self) {
        self.style_world_update_materializations.set(
            self.style_world_update_materializations
                .get()
                .saturating_add(1),
        );
    }

    #[cfg(test)]
    pub(crate) fn style_world_update_materializations_for_test(&self) -> u64 {
        self.style_world_update_materializations.get()
    }

    #[cfg(test)]
    pub(crate) fn note_style_world_full_snapshot_for_test(&self) {
        self.style_world_full_snapshots
            .set(self.style_world_full_snapshots.get().saturating_add(1));
    }

    #[cfg(test)]
    pub(crate) fn style_world_full_snapshots_for_test(&self) -> u64 {
        self.style_world_full_snapshots.get()
    }

    #[cfg(test)]
    pub(crate) fn note_style_world_document_scope_materialization_for_test(&self) {
        self.style_world_document_scope_materializations.set(
            self.style_world_document_scope_materializations
                .get()
                .saturating_add(1),
        );
    }

    #[cfg(test)]
    pub(crate) fn style_world_document_scope_materializations_for_test(&self) -> u64 {
        self.style_world_document_scope_materializations.get()
    }

    #[cfg(test)]
    pub(crate) fn note_style_world_shadow_scope_materialization_for_test(&self) {
        self.style_world_shadow_scope_materializations.set(
            self.style_world_shadow_scope_materializations
                .get()
                .saturating_add(1),
        );
    }

    #[cfg(test)]
    pub(crate) fn style_world_shadow_scope_materializations_for_test(&self) -> u64 {
        self.style_world_shadow_scope_materializations.get()
    }

    #[cfg(test)]
    pub(crate) fn inline_style_base_url_count_for_document_for_test(
        &self,
        document: DomHandle,
    ) -> usize {
        self.style_engine
            .inline_style_base_url_count_for_document_for_test(document)
    }

    #[cfg(test)]
    pub(crate) fn computed_style_cache_entry_count_for_document_for_test(
        &self,
        document: DomHandle,
    ) -> usize {
        self.style_engine
            .computed_style_cache_entry_count_for_document_for_test(document)
    }

    #[cfg(test)]
    pub(crate) fn active_document_style_world_count_for_test(&self) -> usize {
        self.style_engine
            .active_document_style_world_count_for_test()
    }

    #[cfg(test)]
    pub(crate) fn document_style_world_is_active_for_test(&self, document: DomHandle) -> bool {
        self.style_engine
            .document_style_world_is_active_for_test(document)
    }

    #[cfg(test)]
    pub(crate) fn retained_style_system_rebuild_count_for_document_for_test(
        &self,
        document: DomHandle,
    ) -> u64 {
        self.style_engine
            .retained_style_system_rebuild_count_for_document_for_test(document)
    }

    #[cfg(test)]
    pub(crate) fn retained_style_system_update_count_for_document_for_test(
        &self,
        document: DomHandle,
    ) -> u64 {
        self.style_engine
            .retained_style_system_update_count_for_document_for_test(document)
    }

    #[cfg(test)]
    pub(crate) fn retained_stylist_identity_for_document_for_test(
        &self,
        document: DomHandle,
    ) -> u64 {
        self.style_engine
            .retained_stylist_identity_for_document_for_test(document)
    }

    #[cfg(test)]
    pub(crate) fn retained_shadow_scope_flush_count_for_document_for_test(
        &self,
        document: DomHandle,
        root: DomHandle,
    ) -> Option<u64> {
        self.style_engine
            .retained_shadow_scope_flush_count_for_document_for_test(document, root)
    }

    #[cfg(test)]
    pub(crate) fn pending_style_invalidation_work_item_count_for_document_for_test(
        &self,
        document: DomHandle,
    ) -> usize {
        self.style_engine
            .pending_style_invalidation_work_item_count_for_document_for_test(document)
    }

    pub(crate) fn specified_svg_url_is_local(
        &self,
        computed: &style::properties::ComputedValues,
        property: style::properties::LonghandId,
        expected: &url::Url,
    ) -> Option<bool> {
        self.style_engine
            .specified_svg_url_is_local(computed, property, expected)
    }

    pub(crate) fn computed_style_overrides_presentation_attribute(
        &self,
        computed: &style::properties::ComputedValues,
        property: style::properties::LonghandId,
    ) -> bool {
        self.style_engine
            .computed_style_overrides_presentation_attribute(computed, property)
    }

    pub(crate) fn style_world_update_plan_for_observation(
        &self,
        document: DomHandle,
        viewport: StyleViewport,
        environment: StyloStyleEnvironment,
        tree_scope_versions: crate::style_engine::StyleTreeScopeVersions,
    ) -> Option<crate::style_engine::StyleWorldUpdatePlan> {
        self.style_engine.style_world_update_plan_for_observation(
            self.dom_host(),
            document,
            viewport,
            environment,
            tree_scope_versions,
        )
    }

    pub(crate) fn with_style_resolution_pass<R>(
        &self,
        document: DomHandle,
        update: Option<&PreparedStyleWorldUpdate>,
        resolve: impl FnOnce(&mut crate::style_engine::StyleResolutionPass<'_, '_>) -> R,
    ) -> R {
        self.style_engine.with_style_resolution_pass(
            self.dom_host(),
            self.document_url(),
            document,
            update,
            resolve,
        )
    }

    pub(crate) fn computed_style_snapshot_from_current_observation(
        &self,
        handle: DomHandle,
        read_document: DomHandle,
        viewport: StyleViewport,
        environment: StyloStyleEnvironment,
        tree_scope_versions: crate::style_engine::StyleTreeScopeVersions,
    ) -> StyleObservationSnapshot {
        let document_context = self.style_source_document_context_for_read_document(read_document);
        self.style_engine
            .computed_style_snapshot_from_current_observation(
                self.dom_host(),
                self.document_url(),
                handle,
                environment,
                document_context.as_ref(),
                read_document,
                viewport,
                tree_scope_versions,
            )
    }

    pub(crate) fn computed_style_snapshot_with_world_update(
        &self,
        handle: DomHandle,
        inputs: &PreparedStyleWorldUpdate,
        read_document: DomHandle,
    ) -> Option<crate::style_engine::StyloComputedStyleSnapshot> {
        let document_context = self.style_source_document_context_for_read_document(read_document);
        self.style_engine
            .computed_style_snapshot_after_world_update(
                self.dom_host(),
                self.document_url(),
                handle,
                inputs,
                document_context.as_ref(),
                read_document,
            )
    }

    pub(crate) fn computed_pseudo_style_snapshot_from_current_observation(
        &self,
        handle: DomHandle,
        pseudo_element: &style::selector_parser::PseudoElement,
        read_document: DomHandle,
    ) -> Option<crate::style_engine::StyloComputedStyleSnapshot> {
        let document_context = self.style_source_document_context_for_read_document(read_document);
        self.style_engine
            .computed_pseudo_style_snapshot_from_current_observation(
                self.dom_host(),
                self.document_url(),
                handle,
                pseudo_element,
                document_context.as_ref(),
                read_document,
            )
    }

    pub(crate) fn resolved_animation_keyframes(
        &self,
        handle: DomHandle,
        name: &style::values::computed::AnimationName,
        default_easing: &style::values::computed::TimingFunction,
    ) -> Option<Vec<crate::style_engine::ResolvedKeyframe>> {
        self.style_engine.resolved_animation_keyframes(
            self.dom_host(),
            handle,
            name,
            default_easing,
        )
    }

    pub(crate) fn animation_parent_style(
        &self,
        handle: DomHandle,
    ) -> Option<(DomHandle, crate::style_engine::StyloComputedStyleSnapshot)> {
        self.style_engine
            .animation_parent_style(self.dom_host(), handle)
    }

    pub(crate) fn animation_device_for_root_style(
        &self,
        document: DomHandle,
        root: &style::servo_arc::Arc<style::properties::ComputedValues>,
    ) -> Option<style::device::Device> {
        self.style_engine
            .animation_device_for_root_style(document, root)
    }

    fn sampled_container_sizes(
        &self,
        document: DomHandle,
    ) -> Option<std::rc::Rc<moli_selector::QueryContainerSizes>> {
        if self.layout_policy == moli_page_types::LayoutPolicy::Lazy
            && !self.layout_pass_active.get()
        {
            self.document_layout_state
                .borrow()
                .frozen_container_sizes(document)
        } else {
            None
        }
    }

    pub(crate) fn project_animation_values(
        &self,
        document: DomHandle,
        handle: DomHandle,
        base: &style::servo_arc::Arc<style::properties::ComputedValues>,
        values: &[crate::animation_model::EffectSample],
        mut style_context: crate::style_engine::AnimationStyleContext<'_>,
    ) -> style::servo_arc::Arc<style::properties::ComputedValues> {
        style_context.container_sizes = self.sampled_container_sizes(document);
        self.style_engine.project_animation_values(
            self.dom_host(),
            document,
            handle,
            base,
            values,
            style_context,
        )
    }

    #[cfg(test)]
    pub(crate) fn note_style_observation_environment_resolution_for_test(&self) {
        self.style_observation_environment_resolutions.set(
            self.style_observation_environment_resolutions
                .get()
                .saturating_add(1),
        );
    }

    #[cfg(test)]
    pub(crate) fn style_observation_environment_resolutions_for_test(&self) -> u64 {
        self.style_observation_environment_resolutions.get()
    }

    pub(crate) fn set_document_url(&mut self, url: url::Url) -> bool {
        let document = self.document_handle();
        let inherited_base = (self.main_document_is_initial_empty()
            && moli_url::is_about_blank(&url))
        .then(|| {
            self.dom_host()
                .node(document)
                .and_then(|node| node.as_document())
                .map(|document| document.fallback_base_url().clone())
        })
        .flatten();
        let target_change = DocumentRuntime::set_document_url(self, url);
        if let Some(base) = inherited_base {
            self.dom_host_mut()
                .set_document_fallback_base_url_for_handle(document, Some(base));
        }
        if let Some((previous_target, next_target)) = target_change {
            self.note_target_style_activity(previous_target, next_target);
        }
        target_change.is_some()
    }

    pub(crate) fn set_dom_document_url_for_handle(
        &mut self,
        document_handle: DomHandle,
        url: url::Url,
    ) -> bool {
        let previous_target = self.dom_host().document_target_element(document_handle);
        let changed = self
            .dom_host_mut()
            .set_document_url_for_handle(document_handle, url);
        let next_target = self.dom_host().document_target_element(document_handle);
        if changed && previous_target != next_target {
            self.note_target_style_activity(previous_target, next_target);
        }
        changed
    }

    pub(crate) fn set_dom_document_content_type_for_handle(
        &mut self,
        document_handle: DomHandle,
        content_type: impl Into<String>,
    ) -> bool {
        self.dom_host_mut()
            .set_document_content_type_for_handle(document_handle, content_type)
    }

    pub(crate) fn set_dom_document_ready_state_for_handle(
        &mut self,
        document_handle: DomHandle,
        ready_state: DocumentReadyState,
    ) -> bool {
        if ready_state != DocumentReadyState::Loading {
            self.clear_document_expect_links(document_handle);
        }
        if ready_state == DocumentReadyState::Complete {
            self.record_svg_document_begin(document_handle);
        }
        let changed = self
            .dom_host_mut()
            .set_document_ready_state_for_handle(document_handle, ready_state);
        if changed && ready_state == DocumentReadyState::Complete {
            self.queue_realtime_font_readiness(document_handle);
        }
        changed
    }

    pub(crate) fn set_pointer_focus(&mut self, pointer: bool) {
        let changes = self.dom_host().set_pointer_focus(pointer);
        self.note_focus_state_changes(&changes);
    }

    pub(crate) fn set_element_focus(&mut self, handle: DomHandle, focus_visible: Option<bool>) {
        self.set_focus_target(FocusTarget::Element(handle), focus_visible);
    }

    pub(crate) fn set_focus_target(&mut self, target: FocusTarget, focus_visible: Option<bool>) {
        let changes = self.dom_host().focus_target(target, focus_visible);
        self.note_focus_state_changes(&changes);
    }

    pub(crate) fn clear_element_focus(&mut self, next: Option<DomHandle>) {
        let changes = self.dom_host().blur_element(next);
        self.note_focus_state_changes(&changes);
    }

    pub(crate) fn note_focus_state_changes(
        &mut self,
        changes: &[crate::dom::native::DomFocusStateChange],
    ) {
        if changes.is_empty() {
            return;
        }
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .invalidate_focus_state_changes(unsafe { &*dom_host }, changes);
        // Moving DOM focus from a customizable select into its picker
        // keeps :focus-within even during the intervening blur events.
        if let Some(select) = self.dom_host().open_select_picker()
            && changes
                .iter()
                .any(|change| change.element == select && change.was_focus_within == Some(true))
        {
            self.hide_select_picker();
        }
        if let Some(pressed) = self.dom_host().space_pressed_control()
            && self.dom_host().active_element_handle() != Some(pressed)
        {
            self.set_space_pressed_control(None);
        }
        self.queue_animation_transition_scan_for_style_invalidation();
        self.note_realtime_focus_style_change();
    }

    pub(crate) fn note_target_style_activity(
        &mut self,
        previous: Option<DomHandle>,
        next: Option<DomHandle>,
    ) {
        if previous != next {
            self.note_realtime_layout_input_change();
        }
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .invalidate_target_change(unsafe { &*dom_host }, previous, next);
        self.queue_animation_transition_scan_for_style_invalidation();
    }

    pub(crate) fn note_element_state_style_activity_with_old_state(
        &mut self,
        element: DomHandle,
        state: StyloElementState,
        old_state: Option<StyloElementState>,
    ) {
        if self.layout_policy().is_realtime()
            && self.dom_host().is_connected(element)
            && (old_state.is_none() || old_state != self.retained_current_element_state(element))
        {
            self.note_realtime_layout_input_change();
        }
        self.invalidate_style_for_element_state_change(element, state, old_state);
    }

    pub(crate) fn note_popover_open_change(
        &mut self,
        element: DomHandle,
        old_state: Option<StyloElementState>,
    ) {
        // set_popover_open already advanced the document revision and recorded
        // the changed element. Keep that path for the next layout, along with
        // the other elements affected by :popover-open selectors.
        self.invalidate_style_for_element_state_change(
            element,
            StyloElementState::POPOVER_OPEN,
            old_state,
        );
        self.invalidate_layout_projection();
        self.request_realtime_rendering_opportunity();
    }

    fn invalidate_style_for_element_state_change(
        &mut self,
        element: DomHandle,
        state: StyloElementState,
        old_state: Option<StyloElementState>,
    ) {
        let dom_host = self.dom_host() as *const _;
        self.style_engine.invalidate_element_state_change(
            unsafe { &*dom_host },
            element,
            state,
            old_state,
        );
        self.queue_animation_transition_scan_for_style_invalidation();
    }

    pub(crate) fn set_space_pressed_control(&mut self, next: Option<DomHandle>) {
        let previous = self.dom_host().space_pressed_control();
        if previous == next {
            return;
        }
        let changes = [previous, next].map(|handle| {
            handle.map(|element| (element, self.retained_current_element_state(element)))
        });
        self.dom_host().set_space_pressed_control(next);
        for (element, old_state) in changes.into_iter().flatten() {
            self.invalidate_style_for_element_state_change(
                element,
                StyloElementState::ACTIVE,
                old_state,
            );
        }
        self.invalidate_layout_projection();
        self.request_realtime_rendering_opportunity();
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn set_hovered_element_for_input(&mut self, hit: Option<DomHandle>) -> bool {
        if self
            .update_pointer_chain(hit, StyloElementState::HOVER)
            .is_none()
        {
            return false;
        }
        self.request_realtime_rendering_opportunity();
        true
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn set_stationary_hover(&mut self, hit: Option<DomHandle>) {
        let Some(changed) = self.update_pointer_chain(hit, StyloElementState::HOVER) else {
            return;
        };
        // The frame already published the new geometry. A different row
        // under the cursor needs another frame only if :hover affects style.
        let documents = changed
            .into_iter()
            .filter_map(|node| self.dom_host().owner_document_handle(node))
            .collect::<HashSet<_>>();
        for document in documents {
            self.drain_pending_style_invalidations_for_computed_style_read_for_document(document);
            if self.style_engine.has_screen_style_invalidation(document) {
                self.request_realtime_rendering_opportunity();
                break;
            }
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn set_pointer_active_element_for_input(&mut self, hit: Option<DomHandle>) {
        if self
            .update_pointer_chain(hit, StyloElementState::ACTIVE)
            .is_some()
        {
            self.request_realtime_rendering_opportunity();
        }
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn refresh_top_layer_pointer_states(&mut self, element: DomHandle) {
        // The target is first in each chain. Rebuild from the original
        // press and the current hover independently, without a new hit test.
        let dom = self.dom_host();
        if dom.element_matches_hover(element) {
            let hit = dom.hovered_element_handles().first().copied();
            self.set_hovered_element_for_input(hit);
        }
        let dom = self.dom_host();
        if dom.element_matches_active(element) {
            let hit = dom.pointer_active_element_handles().first().copied();
            self.set_pointer_active_element_for_input(hit);
        }
    }

    #[cfg(feature = "devtools")]
    fn update_pointer_chain(
        &mut self,
        hit: Option<DomHandle>,
        state: StyloElementState,
    ) -> Option<Vec<DomHandle>> {
        // The original press and the current hover use the same composed
        // ancestors and label associations, but have independent lifetimes.
        let next = pointer_chain_for_input_hit(self, hit);
        let previous = if state == StyloElementState::ACTIVE {
            self.dom_host().pointer_active_element_handles()
        } else {
            self.dom_host().hovered_element_handles()
        };
        if previous == next {
            return None;
        }
        let changed = previous
            .iter()
            .chain(&next)
            .copied()
            .filter(|handle| previous.contains(handle) != next.contains(handle))
            .collect::<Vec<_>>();
        let old_states = changed
            .iter()
            .map(|handle| (*handle, self.retained_current_element_state(*handle)))
            .collect::<Vec<_>>();
        let updated = if state == StyloElementState::ACTIVE {
            self.dom_host().set_pointer_active_element_handles(next)
        } else {
            self.dom_host().set_hovered_element_handles(next)
        };
        if !updated {
            return None;
        }
        for (handle, old_state) in old_states {
            self.invalidate_style_for_element_state_change(handle, state, old_state);
        }
        // Keep the published layout available while Stylo classifies the
        // state change. Repaint-only changes can reuse its numeric geometry.
        self.invalidate_layout_projection();
        Some(changed)
    }

    pub(crate) fn note_custom_state_style_activity(
        &mut self,
        element: DomHandle,
        state_name: &str,
        old_custom_states: Vec<String>,
    ) {
        self.note_custom_states_style_activity(
            element,
            vec![state_name.to_owned()],
            old_custom_states,
        );
    }

    pub(crate) fn note_custom_states_style_activity(
        &mut self,
        element: DomHandle,
        state_names: Vec<String>,
        old_custom_states: Vec<String>,
    ) {
        if !state_names.is_empty() && self.dom_host().is_connected(element) {
            self.note_realtime_layout_input_change();
        }
        let dom_host = self.dom_host() as *const _;
        self.style_engine.invalidate_custom_state_change(
            unsafe { &*dom_host },
            element,
            state_names,
            old_custom_states,
        );
        self.queue_animation_transition_scan_for_style_invalidation();
    }

    pub(crate) fn set_media_paused(&mut self, handle: DomHandle, paused: bool) -> bool {
        self.synchronize_media_clock(handle);
        let old_state = self.retained_current_element_state(handle);
        let changed = unsafe {
            DocumentRuntime::set_media_paused(&mut *self.document_runtime, handle, paused)
        };
        if changed {
            self.note_element_state_style_activity_with_old_state(
                handle,
                StyloElementState::PAUSED,
                old_state,
            );
        }
        self.rebase_media_clock_from_element(handle);
        if paused
            && changed
            && let Some(position) = self
                .dom_host()
                .node(handle)
                .and_then(Node::as_element)
                .map(|element| element.media_current_time())
        {
            self.request_media_video_frame(handle, position, false);
        }
        changed
    }

    pub(crate) fn set_media_error_code(
        &mut self,
        handle: DomHandle,
        error_code: Option<u32>,
    ) -> bool {
        unsafe {
            DocumentRuntime::set_media_error_code(&mut *self.document_runtime, handle, error_code)
        }
    }

    pub(crate) fn set_media_muted(&mut self, handle: DomHandle, muted: bool) -> bool {
        let was_muted = self
            .dom_host()
            .element(handle)
            .is_some_and(|element| element.media_muted());
        let old_state = self.retained_current_element_state(handle);
        // A first assignment overrides the content attribute even when the
        // effective value stays the same. Only a value change fires volumechange.
        let stored =
            unsafe { DocumentRuntime::set_media_muted(&mut *self.document_runtime, handle, muted) };
        let changed = stored && was_muted != muted;
        if changed {
            self.note_element_state_style_activity_with_old_state(
                handle,
                StyloElementState::MUTED,
                old_state,
            );
        }
        changed
    }

    pub(crate) fn set_media_seeking(&mut self, handle: DomHandle, seeking: bool) -> bool {
        self.synchronize_media_clock(handle);
        let old_state = self.retained_current_element_state(handle);
        let changed = unsafe {
            DocumentRuntime::set_media_seeking(&mut *self.document_runtime, handle, seeking)
        };
        if changed {
            self.note_element_state_style_activity_with_old_state(
                handle,
                StyloElementState::SEEKING,
                old_state,
            );
        }
        self.rebase_media_clock_from_element(handle);
        changed
    }

    pub(crate) fn retained_current_element_state(
        &self,
        element: DomHandle,
    ) -> Option<StyloElementState> {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .retained_current_element_state(unsafe { &*dom_host }, element)
    }

    pub(crate) fn set_select_value(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        value: impl Into<moli_dom::native::DomStringValue>,
    ) -> bool {
        // Capture selected peers before the native multi-option commit. The
        // same wrapper serves the Web setter and native autofill.
        let old_states = self
            .dom_host()
            .select_option_elements(handle)
            .into_iter()
            .filter_map(|option| {
                let selected = self
                    .dom_host()
                    .node(option)
                    .and_then(Node::as_element)?
                    .selected();
                Some((
                    option,
                    selected,
                    self.retained_current_element_state(option),
                ))
            })
            .collect::<Vec<_>>();
        let validity = self.snapshot_select_validity(handle);
        let changed = unsafe {
            DocumentRuntime::set_select_value(
                &mut *self.document_runtime,
                scope,
                host_ptr,
                handle,
                value,
            )
        };
        if changed {
            self.invalidate_validity_snapshots(validity);
            for (option, was_selected, old_state) in old_states {
                let selected = self
                    .dom_host()
                    .node(option)
                    .and_then(Node::as_element)
                    .is_some_and(|element| element.selected());
                if selected != was_selected {
                    self.note_element_state_style_activity_with_old_state(
                        option,
                        StyloElementState::CHECKED | StyloElementState::VALIDITY_STATES,
                        old_state,
                    );
                }
            }
            // The native commit already advances dom_version. Its selected
            // content must also request observer work without a geometry read.
            self.request_realtime_rendering_opportunity();
        }
        changed
    }

    pub(crate) fn set_input_files(
        &mut self,
        handle: DomHandle,
        files: Vec<crate::dom::native::SelectedFile>,
    ) -> bool {
        let old_state = self.retained_current_element_state(handle);
        let container_old_states = self.retained_old_states_for_validity_container_change(handle);
        let changed =
            unsafe { DocumentRuntime::set_input_files(&mut *self.document_runtime, handle, files) };
        if changed {
            self.note_input_value_state_style_activity(handle, old_state, &container_old_states);
        }
        changed
    }

    // Only user edits start a pending change. A script write during an
    // input handler must keep the original value for comparison on blur.
    pub(crate) fn set_input_value(
        &mut self,
        handle: DomHandle,
        value: impl Into<moli_dom::native::DomStringValue>,
    ) -> bool {
        self.set_input_value_replacing(handle, value, None)
    }

    pub(crate) fn set_input_value_replacing(
        &mut self,
        handle: DomHandle,
        value: impl Into<moli_dom::native::DomStringValue>,
        replaced: Option<std::ops::Range<u32>>,
    ) -> bool {
        self.clear_text_control_history(handle);
        let old_state = self.retained_current_element_state(handle);
        let container_old_states = self.retained_old_states_for_validity_container_change(handle);
        let changed =
            unsafe { DocumentRuntime::set_input_value(&mut *self.document_runtime, handle, value) };
        if changed {
            self.reconcile_value_ranges(handle, replaced);
            self.reconcile_text_control_selection_value(handle);
            self.note_input_value_state_style_activity(handle, old_state, &container_old_states);
        }
        changed
    }

    pub(crate) fn set_input_value_with_dirty(
        &mut self,
        handle: DomHandle,
        value: impl Into<moli_dom::native::DomStringValue>,
        dirty: bool,
    ) -> bool {
        self.clear_text_control_history(handle);
        let old_state = self.retained_current_element_state(handle);
        let container_old_states = self.retained_old_states_for_validity_container_change(handle);
        let changed = unsafe {
            DocumentRuntime::set_input_value_with_dirty(
                &mut *self.document_runtime,
                handle,
                value,
                dirty,
            )
        };
        if changed {
            self.reconcile_value_ranges(handle, None);
            self.reconcile_text_control_selection_value(handle);
            self.note_input_value_state_style_activity(handle, old_state, &container_old_states);
        }
        changed
    }

    pub(crate) fn set_input_value_from_user_edit(
        &mut self,
        handle: DomHandle,
        value: impl Into<moli_dom::native::DomStringValue>,
        replaced: std::ops::Range<u32>,
    ) -> bool {
        let old_state = self.retained_current_element_state(handle);
        let container_old_states = self.retained_old_states_for_validity_container_change(handle);
        // Change on blur compares the submitted values, even when an edit
        // changes only the text in the number editor.
        let initial_value = self
            .pending_text_control_change_commit
            .as_ref()
            .is_none_or(|commit| commit.handle != handle)
            .then(|| self.dom_host().text_control_value_dom_string(handle));
        let changed = unsafe {
            DocumentRuntime::set_input_value_from_user_edit(
                &mut *self.document_runtime,
                handle,
                value,
            )
        };
        if changed {
            if let Some(committed_value) = initial_value {
                self.pending_text_control_change_commit =
                    Some(super::PendingTextControlChangeCommit {
                        handle,
                        committed_value,
                    });
            }
            self.reconcile_value_ranges(handle, Some(replaced));
            self.reconcile_text_control_selection_value(handle);
            self.note_input_value_state_style_activity(handle, old_state, &container_old_states);
        }
        changed
    }

    #[cfg(feature = "devtools")]
    pub(crate) fn set_autofilled(&mut self, handle: DomHandle, autofilled: bool) -> bool {
        let old_state = self.retained_current_element_state(handle);
        let changed = unsafe {
            DocumentRuntime::set_autofilled(&mut *self.document_runtime, handle, autofilled)
        };
        if changed {
            self.note_element_state_style_activity_with_old_state(
                handle,
                StyloElementState::AUTOFILL,
                old_state,
            );
        }
        changed
    }

    pub(crate) fn set_web_mcp_activity(&mut self, handle: DomHandle, form: bool, submit: bool) {
        let old_state = self.retained_current_element_state(handle);
        if unsafe {
            DocumentRuntime::set_web_mcp_activity(&mut *self.document_runtime, handle, form, submit)
        } {
            self.note_element_state_style_activity_with_old_state(
                handle,
                StyloElementState::TOOL_FORM_ACTIVE | StyloElementState::TOOL_SUBMIT_ACTIVE,
                old_state,
            );
        }
    }

    fn note_input_value_state_style_activity(
        &mut self,
        handle: DomHandle,
        old_state: Option<StyloElementState>,
        container_old_states: &[(DomHandle, StyloElementState)],
    ) {
        self.note_element_state_style_activity_with_old_state(
            handle,
            StyloElementState::AUTOFILL
                | StyloElementState::PLACEHOLDER_SHOWN
                | StyloElementState::LTR
                | StyloElementState::RTL
                | StyloElementState::INRANGE
                | StyloElementState::OUTOFRANGE
                | StyloElementState::VALIDITY_STATES,
            old_state,
        );
        if self
            .dom_host()
            .get_attribute(handle, "dir")
            .is_some_and(|value| value.eq_ignore_ascii_case("auto"))
        {
            // The resolved direction is also synthesized into the CSS cascade as
            // a presentation hint, so changing the value must rebuild the input's
            // style even when no selector depends on :dir().
            self.note_style_subtree_context_change(handle);
        }
        for (container, old_state) in container_old_states {
            self.note_element_state_style_activity_with_old_state(
                *container,
                StyloElementState::VALIDITY_STATES,
                Some(*old_state),
            );
        }
        // Native values already advance dom_version, but their content and
        // intrinsic sizing can change without any pseudo-class transition.
        self.request_realtime_rendering_opportunity();
    }

    pub(crate) fn set_checked_state(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        checked: bool,
    ) -> bool {
        let old_states = self.retained_old_states_for_checked_state_change(handle, checked);
        unsafe {
            DocumentRuntime::set_checked_state_with_old_states(
                &mut *self.document_runtime,
                scope,
                host_ptr,
                handle,
                checked,
                &old_states,
            )
        }
    }

    pub(crate) fn set_checked_state_with_dirty(
        &mut self,
        host_ptr: *mut PageScriptHost,
        handle: DomHandle,
        checked: bool,
        dirty: bool,
    ) -> bool {
        let old_states = self.retained_old_states_for_checked_state_change(handle, checked);
        unsafe {
            DocumentRuntime::set_checked_state_with_dirty_and_old_states(
                &mut *self.document_runtime,
                host_ptr,
                handle,
                checked,
                dirty,
                &old_states,
            )
        }
    }

    fn retained_old_states_for_checked_state_change(
        &self,
        handle: DomHandle,
        checked: bool,
    ) -> Vec<(DomHandle, StyloElementState)> {
        self.dom_host()
            .checked_state_change_candidate_handles(handle, checked)
            .into_iter()
            .filter_map(|candidate| {
                self.retained_current_element_state(candidate)
                    .map(|state| (candidate, state))
            })
            .collect()
    }

    pub(crate) fn snapshot_select_validity(
        &self,
        select: DomHandle,
    ) -> Vec<(DomHandle, StyloElementState)> {
        let mut states = self.retained_old_states_for_validity_container_change(select);
        if let Some(state) = self.retained_current_element_state(select) {
            states.push((select, state));
        }
        states
    }

    pub(crate) fn invalidate_validity_snapshots(
        &mut self,
        snapshots: impl IntoIterator<Item = (DomHandle, StyloElementState)>,
    ) {
        for (element, state) in snapshots {
            self.note_element_state_style_activity_with_old_state(
                element,
                StyloElementState::VALIDITY_STATES,
                Some(state),
            );
        }
    }

    pub(crate) fn set_internals_form_validity(
        &mut self,
        handle: DomHandle,
        validity: moli_dom::forms::FormControlValidity,
    ) {
        let old_state = self.retained_current_element_state(handle);
        let containers = self.retained_old_states_for_validity_container_change(handle);
        if self
            .dom_host_mut()
            .set_internals_form_validity(handle, validity)
        {
            self.note_element_state_style_activity_with_old_state(
                handle,
                StyloElementState::VALIDITY_STATES,
                old_state,
            );
            self.invalidate_validity_snapshots(containers);
        }
    }

    pub(crate) fn set_user_validity(&mut self, handle: DomHandle, user_validity: bool) -> bool {
        if self
            .dom_host()
            .node(handle)
            .and_then(Node::as_element)
            .is_none_or(|element| {
                !element.supports_user_validity()
                    || (element.user_validity() == user_validity
                        && !element.user_validity_pending())
            })
        {
            return false;
        }
        let old_state = self.retained_current_element_state(handle);
        if !self.dom_host_mut().set_user_validity(handle, user_validity) {
            return false;
        }
        self.note_element_state_style_activity_with_old_state(
            handle,
            StyloElementState::USER_VALID | StyloElementState::USER_INVALID,
            old_state,
        );
        true
    }

    pub(crate) fn retained_old_states_for_validity_container_change(
        &self,
        handle: DomHandle,
    ) -> Vec<(DomHandle, StyloElementState)> {
        let mut containers = Vec::new();
        if let Some(form) = super::super::element::form_associated_form_owner(self, handle) {
            push_unique_handle(&mut containers, form);
        }
        let mut current = self.dom_host().parent_node(handle);
        while let Some(parent) = current {
            if self.dom_host().is_html_element_named(parent, "form")
                || self.dom_host().is_html_element_named(parent, "fieldset")
            {
                push_unique_handle(&mut containers, parent);
            }
            current = self.dom_host().parent_node(parent);
        }
        containers
            .into_iter()
            .filter_map(|container| {
                self.retained_current_element_state(container)
                    .map(|state| (container, state))
            })
            .collect()
    }

    fn form_state_targets_for_child_list_mutations(
        &self,
        effects: &[StyleMutationEffect],
    ) -> (Vec<DomHandle>, Vec<DomHandle>) {
        let dom = self.dom_host();
        let mut validity = Vec::new();
        let mut disabled = Vec::new();
        for effect in effects {
            let StyleMutationEffect::ChildList {
                parent,
                added_nodes,
                removed_nodes,
                ..
            } = effect
            else {
                continue;
            };
            let mut found_group = false;
            let mut current = Some(*parent);
            while let Some(handle) = current {
                if dom.is_html_element_named(handle, "form")
                    || dom.is_html_element_named(handle, "fieldset")
                {
                    push_unique_handle(&mut validity, handle);
                } else if !found_group && dom.is_html_element_named(handle, "rangegroup") {
                    push_unique_handle(&mut disabled, handle);
                    found_group = true;
                }
                current = dom.parent_node(handle);
            }
            // The splice already restyles inserted subtrees. Only the first
            // surviving legend can gain or lose an exemption without moving.
            if dom
                .node(*parent)
                .and_then(Node::as_element)
                .is_some_and(|element| {
                    element.is_html_form_control_group() && element.has_attribute("disabled")
                })
                && added_nodes
                    .iter()
                    .chain(removed_nodes)
                    .any(|&node| dom.is_html_element_named(node, "legend"))
                && let Some(legend) = dom.child_handles(*parent).find(|child| {
                    dom.is_html_element_named(*child, "legend") && !added_nodes.contains(child)
                })
            {
                disabled.extend(dom.collect_matching_elements(legend, false, |control| {
                    dom.node(control)
                        .and_then(Node::as_element)
                        .is_some_and(|element| element.supports_disabled())
                }));
            }
        }
        (validity, disabled)
    }

    pub(crate) fn note_style_mutation_effects(&mut self, effects: &[StyleMutationEffect]) {
        // The native DOM revision already covers removals from a live tree,
        // even when the removed roots themselves are now disconnected.
        if self.layout_policy().is_realtime()
            && effects.iter().any(|effect| {
                effect.touches_connected_tree(self.dom_host())
                    && effect.affects_native_layout(self.dom_host())
            })
        {
            self.request_realtime_rendering_opportunity();
        }
        if effects
            .iter()
            .any(|effect| effect.affects_layout_metric(self.dom_host()))
        {
            self.clear_layout_rect_cache();
        }
        if self.layout_policy() == moli_page_types::LayoutPolicy::Mock {
            let changed_iframe_attributes = effects.iter().filter_map(|effect| {
                let StyleMutationEffect::Attribute { element, .. } = effect else {
                    return None;
                };
                (self.dom_host().is_html_element_named(*element, "iframe")
                    && effect.affects_layout_metric(self.dom_host()))
                .then_some(*element)
            });
            self.invalidate_mock_frame_viewports(changed_iframe_attributes);
        }
        let (validity_containers, disabled_controls) =
            self.form_state_targets_for_child_list_mutations(effects);
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .invalidate_dom_mutations(unsafe { &*dom_host }, effects);
        // Child-list effects arrive after the splice, when the old aggregate
        // validity or disabled state is no longer available.
        for container in validity_containers {
            self.note_element_state_style_activity_with_old_state(
                container,
                StyloElementState::VALIDITY_STATES,
                None,
            );
        }
        for control in disabled_controls {
            self.note_element_state_style_activity_with_old_state(
                control,
                StyloElementState::DISABLED
                    | StyloElementState::ENABLED
                    | StyloElementState::VALIDITY_STATES,
                None,
            );
        }
        if !effects.is_empty() {
            crate::native_bridge::animation::css::note_style_mutations(self, effects);
            self.queue_animation_transition_scan_for_style_invalidation();
        }
    }

    pub(crate) fn note_element_inline_style_subtree_activity(&mut self, root: DomHandle) {
        if self.dom_host().is_connected(root) {
            self.dom_host().note_tracked_inline_style_target(root);
            self.request_realtime_rendering_opportunity();
        }
        self.clear_layout_rect_cache();
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .invalidate_inline_style_subtree(unsafe { &*dom_host }, root);
        crate::native_bridge::animation::css::note_inline_style_change(self, root);
        self.queue_animation_transition_scan_for_style_invalidation();
    }

    pub(crate) fn note_style_subtree_context_change(&mut self, root: DomHandle) {
        if self.dom_host().is_connected(root)
            && let Some(document) = self.dom_host().owner_document_handle(root)
        {
            self.note_realtime_document_layout_input_change(document);
        }
        self.clear_layout_rect_cache();
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .invalidate_style_subtree(unsafe { &*dom_host }, root);
        self.queue_animation_transition_scan_for_style_invalidation();
    }

    pub(crate) fn migrate_inline_style_metadata_in_subtree(&mut self, root: DomHandle) {
        let dom_host = self.dom_host() as *const _;
        self.style_engine
            .migrate_inline_style_metadata_subtree_with_host(unsafe { &*dom_host }, root);
    }

    pub(crate) fn ensure_element_inline_style_base_url(
        &mut self,
        handle: DomHandle,
        base_url: url::Url,
    ) {
        let dom_host = self.dom_host() as *const _;
        self.style_engine.ensure_inline_style_base_url_with_host(
            unsafe { &*dom_host },
            handle,
            base_url,
        );
    }

    pub(crate) fn set_element_inline_style_base_url(
        &mut self,
        handle: DomHandle,
        base_url: url::Url,
    ) {
        let dom_host = self.dom_host() as *const _;
        self.style_engine.set_inline_style_base_url_with_host(
            unsafe { &*dom_host },
            handle,
            base_url,
        );
    }

    pub(crate) fn existing_element_inline_style_base_url(
        &self,
        handle: DomHandle,
    ) -> Option<url::Url> {
        self.style_engine
            .inline_style_base_url_with_host(self.dom_host(), handle)
    }

    pub(crate) fn clear_element_inline_style_base_url(&mut self, handle: DomHandle) {
        self.style_engine.clear_inline_style_base_url(handle);
    }

    pub(crate) fn element_cssom_style(
        &self,
        handle: DomHandle,
    ) -> Option<&crate::css_style::CssomStyleAttribute> {
        self.dom_host()
            .dom()
            .find_attribute(handle, "style")?
            .cssom_style()
    }

    pub(crate) fn inline_style_quirks_mode(
        &self,
        document: DomHandle,
    ) -> style::context::QuirksMode {
        self.dom_host()
            .node(document)
            .and_then(Node::as_document)
            .map(|document| document.quirks_mode())
            .unwrap_or(style::context::QuirksMode::NoQuirks)
    }

    pub(crate) fn element_inline_style_declaration_state(
        &self,
        handle: DomHandle,
    ) -> Option<
        parking_lot::MappedRwLockReadGuard<'_, crate::css_style::CssInlineStyleDeclarationState>,
    > {
        let source = self.element_cssom_style(handle)?;
        let document = self.dom_host().owner_document_handle(handle)?;
        Some(
            source.read_in_document(document, self.inline_style_quirks_mode(document), || {
                self.existing_element_inline_style_base_url(handle)
                    .unwrap_or_else(|| self.element_inline_style_base_url(handle))
            }),
        )
    }

    pub(crate) fn can_defer_cssom_attribute(&self, handle: DomHandle) -> bool {
        let dom = self.dom_host();
        // Undo and redo need both serialized values even without a MutationObserver.
        !dom.devtools_mutation_records_enabled()
            && !dom.editing_mutation_records_enabled()
            && !self.has_dom_debugger_dom_breakpoints()
            && (!dom.is_connected(handle)
                || !self
                    .style_engine
                    .has_retained_style_attribute_selector(dom, handle)
                // An unprepared style world conservatively reports a
                // dependency. With no author sources, no selector can use
                // the serialized attribute during that update.
                || dom.owner_document_handle(handle).is_some_and(|document| {
                    !self.document_has_active_author_stylesheet_sources(document)
                }))
    }

    pub(crate) fn set_element_inline_style_current_base_url(&mut self, handle: DomHandle) {
        let base_url = self.element_inline_style_base_url(handle);
        self.set_element_inline_style_base_url(handle, base_url);
    }

    pub(crate) fn mark_disconnected_shadow_roots_in_subtree(&mut self, root: DomHandle) {
        for shadow_root in self.shadow_roots_in_subtree(root) {
            self.disconnected_shadow_roots.insert(shadow_root);
        }
    }

    pub(crate) fn clear_disconnected_shadow_roots_in_subtree(&mut self, root: DomHandle) {
        if self.disconnected_shadow_roots.is_empty() {
            return;
        }
        for shadow_root in self.shadow_roots_in_subtree(root) {
            self.disconnected_shadow_roots.remove(&shadow_root);
        }
    }

    pub(crate) fn shadow_root_is_disconnected_for_style(&self, root: DomHandle) -> bool {
        self.disconnected_shadow_roots.contains(&root)
    }

    fn shadow_roots_in_subtree(&self, root: DomHandle) -> Vec<DomHandle> {
        let dom = self.dom_host();
        if !dom.has_shadow_roots() {
            return Vec::new();
        }
        dom.shadow_including_subtree(root)
            .filter_map(|handle| dom.shadow_root_handle(handle))
            .collect()
    }

    pub(crate) fn permission_state(&self, permission_name: &str) -> &str {
        let current_origin = unsafe {
            (&*self.document_runtime)
                .document_url()
                .origin()
                .ascii_serialization()
        };
        self.permission_state_for_origins(permission_name, &current_origin, &current_origin)
    }

    pub(crate) fn permission_state_for_origins(
        &self,
        permission_name: &str,
        requesting_origin: &str,
        embedding_origin: &str,
    ) -> &str {
        let mut default_state = None;

        for override_entry in self.permission_overrides.iter().rev() {
            let Some(name) = permission_override_name(override_entry) else {
                continue;
            };
            if !permission_names_match(name, permission_name) {
                continue;
            }

            let Some(configured_embedding_origin) = override_entry.origin.as_deref() else {
                if default_state.is_none() {
                    default_state = Some(override_entry.setting.as_str());
                }
                continue;
            };
            let configured_requesting_origin = override_entry
                .embedded_origin
                .as_deref()
                .unwrap_or(configured_embedding_origin);
            if configured_embedding_origin == embedding_origin
                && configured_requesting_origin == requesting_origin
            {
                return override_entry.setting.as_str();
            }
        }

        default_state.unwrap_or(match permission_name {
            "background-sync" | "periodic-background-sync" | "persistent-storage" => "granted",
            _ => "prompt",
        })
    }

    pub(crate) fn set_network_offline(&mut self, offline: bool) {
        self.network_offline = offline;
        if let Some(resource_loader) = self.current_main_document_resource_loader() {
            resource_loader
                .request_client()
                .set_network_offline(offline);
        }
        for worker in self.workers.values() {
            if let super::workers::WorkerExecutionState::Running { handle } = &worker.execution {
                handle.set_network_offline(offline);
            }
        }
    }

    pub(crate) fn network_offline(&self) -> bool {
        self.network_offline
    }

    pub(crate) fn set_bypass_service_worker(&mut self, bypass: bool) {
        if let Some(resource_loader) = self.current_main_document_resource_loader() {
            resource_loader
                .request_client()
                .set_bypass_service_worker(bypass);
        }
    }

    pub(crate) fn set_cache_disabled(&mut self, disabled: bool) {
        if let Some(resource_loader) = self.current_main_document_resource_loader() {
            resource_loader
                .request_client()
                .set_cache_disabled(disabled);
        }
        for worker in self.workers.values() {
            if let super::workers::WorkerExecutionState::Running { handle } = &worker.execution {
                handle.set_cache_disabled(disabled);
            }
        }
    }

    pub(crate) fn set_blocked_url_patterns(&mut self, patterns: &[String]) {
        self.blocked_url_patterns = patterns.to_vec();
        if let Some(resource_loader) = self.current_main_document_resource_loader() {
            resource_loader
                .request_client()
                .set_blocked_url_patterns(patterns);
        }
        for worker in self.workers.values() {
            if let super::workers::WorkerExecutionState::Running { handle } = &worker.execution {
                handle.set_blocked_url_patterns(patterns);
            }
        }
    }

    pub(crate) fn blocked_url_patterns(&self) -> &[String] {
        &self.blocked_url_patterns
    }

    pub(crate) fn is_url_blocked(&self, url: &url::Url) -> bool {
        let value = url.as_str();
        self.blocked_url_patterns
            .iter()
            .any(|pattern| moli_fetch::url_pattern_matches(pattern, value))
    }

    #[cfg(any(test, feature = "devtools"))]
    pub(crate) fn set_fetch_subresource_interception(
        &mut self,
        classes: crate::types::SubresourceInterceptionClasses,
    ) {
        self.page_network_policy
            .set_subresource_interception(classes);
    }

    pub(crate) fn should_intercept_subresource(
        &self,
        resource_type: SubresourceResourceType,
    ) -> bool {
        self.page_network_policy
            .should_intercept_subresource(resource_type)
    }
}
