use super::*;

use crate::{
    host::RuntimeScriptPreparationContext,
    planning::{PreparedScript, ScriptSource},
    types::ScriptKind,
};

impl PageScriptHost {
    // Inline modules and import maps both commit before invoking policy callbacks.
    // A callback can replace the Document or move the script into another one.
    fn prepare_child_dynamic_inline_source(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        document: DomHandle,
        script: DomHandle,
        source: &str,
        nonce: Option<&str>,
        integrity: Option<&str>,
    ) -> Option<(DomHandle, String)> {
        let (child, owner) = {
            let host = unsafe { &mut *host_ptr };
            let child = host.child_browsing_context_handle_by_document_handle(scope, document)?;
            let owner = host.current_child_document_task_owner(child)?;
            if host.child_browsing_context_document_handle(child) != Some(document)
                || host.dom_host().owner_document_handle(script) != Some(document)
            {
                return None;
            }
            let _ = host.dom_host_mut().set_script_already_started(script, true);
            (child, owner)
        };
        let source = crate::native_bridge::element::inline_script_source_for_execution(
            scope,
            host_ptr,
            script,
            source,
            crate::content_security_policy::ContentSecurityPolicyScriptElementRequest {
                nonce,
                integrity,
                parser_inserted: false,
            },
        )?;
        let host = unsafe { &*host_ptr };
        if host.current_child_document_task_owner(child) != Some(owner)
            || host.child_browsing_context_document_handle(child) != Some(document)
            || host.dom_host().owner_document_handle(script) != Some(document)
        {
            return None;
        }
        Some((child, source))
    }

    pub(crate) fn register_child_dynamic_document_import_map(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        document: DomHandle,
        script: DomHandle,
        preparation: RuntimeScriptPreparationContext,
        source: String,
    ) {
        let base_url = preparation.base_url().clone();
        let Some((child, source)) = Self::prepare_child_dynamic_inline_source(
            scope,
            host_ptr,
            document,
            script,
            &source,
            preparation.into_fetch_metadata().nonce.as_deref(),
            None,
        ) else {
            return;
        };
        if let Err(error) = unsafe { &mut *host_ptr }
            .register_current_child_document_import_map(child, document, &source, &base_url)
        {
            tracing::warn!(?child, ?document, ?script, %error, "child dynamic import map registration failed");
        }
    }

    pub(crate) fn queue_child_dynamic_document_script(
        scope: &mut v8::PinScope<'_, '_>,
        host_ptr: *mut Self,
        document: DomHandle,
        node: DomHandle,
        prepare: impl FnOnce(usize) -> Result<PreparedScript, String>,
    ) {
        let host = unsafe { &mut *host_ptr };
        let Some(child) = host.child_browsing_context_handle_by_document_handle(scope, document)
        else {
            return;
        };
        let Some(owner) = host.current_child_document_task_owner(child) else {
            return;
        };
        if host.dom_host().owner_document_handle(node) != Some(document) {
            return;
        }
        let position = host
            .child_document_script_ready_tasks
            .next_dynamic_position(child, owner);
        let mut script = match prepare(position) {
            Ok(script) => script,
            Err(error) => {
                tracing::warn!(?node, ?document, %error, "failed to prepare child runtime script");
                return;
            }
        };
        match &mut script.source {
            ScriptSource::Inline(source) => {
                let Some((_, checked)) = Self::prepare_child_dynamic_inline_source(
                    scope,
                    host_ptr,
                    document,
                    node,
                    source,
                    script.fetch_metadata.nonce.as_deref(),
                    script.fetch_metadata.integrity.as_deref(),
                ) else {
                    return;
                };
                *source = checked;
            }
            ScriptSource::External => {
                if script.kind == ScriptKind::Module {
                    let _ = host.dom_host_mut().set_script_already_started(node, true);
                }
            }
            ScriptSource::Loaded(_) | ScriptSource::LoadedBinary { .. } => return,
        }
        let (kind, mode) = (script.kind, script.mode);
        let host = unsafe { &mut *host_ptr };
        script.document_referrer_policy =
            crate::context_bootstrap::document_referrer_policy_for_native_document(host, document);
        let queued = match script.kind {
            ScriptKind::Module => {
                host.queue_child_module_root_for_current_document(child, node, script)
            }
            ScriptKind::Classic => host
                .queue_child_external_classic_document_script_for_current_document(
                    child, document, node, script,
                ),
            ScriptKind::ImportMap | ScriptKind::DataBlock => return,
        };
        if queued {
            host.child_document_script_ready_tasks
                .register_dynamic_script(owner, node, position, mode, kind);
        } else {
            host.unblock_rendering_on(node);
            tracing::debug!(
                ?child,
                ?document,
                ?node,
                "child runtime script queue rejected prepared script"
            );
        }
    }

    pub(crate) fn execute_document_dynamic_inline_classic_script_on_current_stack(
        &mut self,
        scope: &mut v8::PinScope<'_, '_>,
        owner_document_handle: DomHandle,
        script_handle: DomHandle,
        source: String,
        fetch_metadata: crate::planning::ScriptFetchMetadata,
    ) -> anyhow::Result<()> {
        if let Some(popup_id) = self.lightweight_popup_id_for_document_handle(owner_document_handle)
        {
            return self.execute_lightweight_popup_dynamic_inline_classic_script_on_current_stack(
                scope,
                popup_id,
                owner_document_handle,
                script_handle,
                source,
                fetch_metadata,
            );
        }
        let Some(child_handle) =
            self.child_browsing_context_handle_by_document_handle(scope, owner_document_handle)
        else {
            return Ok(());
        };
        if !self.child_browsing_context_is_live(child_handle)
            || self.child_browsing_context_document_handle(child_handle)
                != Some(owner_document_handle)
            || self.dom_host().owner_document_handle(script_handle) != Some(owner_document_handle)
        {
            return Ok(());
        }
        let Some(owner) = self
            .frame_owner_store
            .current_child_document_task_owner(child_handle)
        else {
            return Ok(());
        };
        let Some(mut job) = self
            .frame_owner_store
            .child_dynamic_classic_script_job_for_owner(
                child_handle,
                owner.local_window_id,
                owner.document_id,
                Some(script_handle),
                source,
            )
        else {
            return Ok(());
        };
        job.script_fetch_metadata = Some(fetch_metadata);
        // Commit before entering V8: the script can remove and reinsert itself,
        // mutate another pending script, or replace its preparation Document.
        let _ = self
            .dom_host_mut()
            .set_script_already_started(script_handle, true);
        let context = self.ensure_prebootstrapped_child_default_context(scope, child_handle)?;
        if self.current_child_document_task_owner(child_handle) != Some(owner)
            || self.dom_host().owner_document_handle(script_handle) != Some(owner_document_handle)
        {
            return Ok(());
        }
        self.execute_child_frame_script_job_on_current_stack(scope, context, job)
    }
}
