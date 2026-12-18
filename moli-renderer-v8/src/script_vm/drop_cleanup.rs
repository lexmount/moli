use super::ScriptVm;

impl Drop for ScriptVm {
    fn drop(&mut self) {
        self.cancel_page_context(crate::runtime::RendererPageContextCancelReason::ContextDropped);
        self.close_page_context_resources_for_context_teardown();
        crate::blob::cleanup_owner_resources(self.resource_owner_id);
        self._context_host
            .borrow_mut()
            .child_document_script_schedulers_mut()
            .clear();
        self.document_runtime.child_document_modulator_store.clear();

        if let Some(runtime) = self.main_world.current() {
            self.renderer_document_isolate
                .with_renderer_document_isolate_mut(|isolate| {
                    let scope = std::pin::pin!(v8::HandleScope::new(isolate));
                    let scope = &mut scope.init();
                    let context = v8::Local::new(scope, &runtime.context);
                    // V8 also clears per-context work for the entered realm.
                    v8::ContextScope::new(scope, context)
                        .context_disposed_notification(v8::ContextDependants::NoDependants);
                });
        }

        self.renderer_document_isolate_teardown
            .unregister_platform_on_context_teardown(&self.renderer_document_isolate);

        self.page_inspector.destroy_all_context_registrations();
        self.page_inspector
            .deactivate_page_vm_binding_for_teardown();

        if let Some(runtime) = self.main_world.current_mut() {
            runtime.release_bridge_ref();
        }
        if let Some(runtime) = self.document_runtime.take_for_retained_document_host() {
            self._context_host
                .borrow_mut()
                .adopt_retained_document_runtime(runtime);
        }
    }
}
