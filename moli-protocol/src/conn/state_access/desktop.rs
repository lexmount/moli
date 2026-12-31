//! Desktop windows share the scheduler's target graph and renderer output journal.
use anyhow::{Context, Result};
use moli_core::{
    RendererPageNavigationState,
    page::{Page, RendererPageWindowIdentity},
    runtime::Browser,
};

use super::ProtocolWorkflowState;
use crate::conn::{
    CommandOwnerScope, PageTargetIdentity, TargetDocumentSecurityContext,
    monotonic_timestamp_seconds,
};
use moli_core::page::RendererMainDocumentCommit;

use crate::conn::{BrowserContext, CdpConnection, DefaultTargetLifecycle, DesktopEvent};

impl CdpConnection {
    pub fn bind_desktop(
        &mut self,
        browser: &Browser,
        events: tokio::sync::mpsc::UnboundedSender<DesktopEvent>,
    ) {
        // The native host supplies its own first tab. Discovery and auto-attach
        // must never materialize the standalone server's default placeholder.
        self.default_target_lifecycle = DefaultTargetLifecycle::Closed;
        self.desktop = Some(events);
        let mut context = BrowserContext::for_desktop(
            self.default_browser_context_id().to_owned(),
            self.initial_storage_partition.handles.clone(),
            browser,
        );
        self.initialize_browser_context_state(&mut context);
        self.insert_browser_context(context);
    }
}

impl super::ProtocolStateHandle {
    /// Reserve the same Page and output journal as Target.createTarget before
    /// any renderer work starts, including adoption of staged popup windows.
    pub async fn open_viewport(
        &self,
        window: RendererPageWindowIdentity,
        popup: Option<Box<moli_core::page::RendererPopupActivationParts>>,
    ) -> Result<String> {
        let (id, creation, pending) = self.with_state(|state| -> Result<_> {
            let conn = state.connection;
            let (id, creation) =
                crate::domains::target::create_viewport_target(conn, window, popup)
                    .map_err(|error| anyhow::anyhow!(error.message))?;
            let target = crate::conn::PageTargetIdentity::new(
                conn.default_browser_context_id(),
                id.as_str(),
            );
            let pending = conn
                .start_initial_document_page_ensure_for_target(&target)?
                .context("missing initial Document")?;
            Ok((id, creation, pending))
        })??;
        let mut driver = super::ProtocolWorkflowDriver::new(self.clone());
        match pending.wait().await {
            Ok(document) => {
                document.install_using(&mut driver).await?;
            }
            Err(failure) => anyhow::bail!(
                self.with_state(|state| state.reset_failed_initial_document(failure))?
            ),
        }
        self.with_state(move |state| {
            let mut events = Vec::new();
            creation
                .emit_automation_creation(state.connection, &mut events)
                .map_err(|error| anyhow::anyhow!(error.message))?;
            if let Some(sender) = state.connection.background_event_sender() {
                for event in events {
                    let _ = sender.send(event);
                }
            }
            Ok(id)
        })?
    }
}

impl ProtocolWorkflowState<'_> {
    pub fn viewport(self, id: &str) -> Option<(Page, RendererPageWindowIdentity)> {
        let host = self
            .connection
            .browser_contexts()
            .find_map(|context| context.page_target(id))?;
        Some((
            host.loaded_page()?.viewport_controller(),
            host.window_identity().clone(),
        ))
    }

    pub fn viewport_navigated(self, id: &str, state: &RendererPageNavigationState) {
        let conn = self.connection;
        let Some(context_id) = conn.browser_context_id_for_target(id).map(str::to_owned) else {
            return;
        };
        let Some(host) = conn
            .browser_context_by_id(&context_id)
            .and_then(|context| context.page_target(id))
        else {
            return;
        };
        if host
            .loaded_page()
            .is_none_or(|page| page.renderer_page_id() != state.document.frame.page_id)
        {
            return;
        }
        let replaced = host
            .runtime_slot
            .committed_renderer_document_binding()
            .is_none_or(|binding| binding.renderer_document_identity() != state.document);
        let loader = replaced.then(|| {
            format!(
                "LID-{:010}",
                conn.network_request_id_allocator.allocate_sequence()
            )
        });
        let Some(host) = conn
            .browser_context_by_id_mut(&context_id)
            .and_then(|context| context.page_target_mut(id))
        else {
            return;
        };
        let mut commit = None;
        if let Some(loader) = loader {
            if host
                .runtime_slot
                .adopt_viewport_document(id, loader.clone(), state)
                .is_none()
            {
                return;
            }
            host.mark_initial_empty_document_exited();
            host.document.reset_for_document(Some(state.document));
            host.document.security =
                TargetDocumentSecurityContext::for_document_url(state.document_url());
            let content_type = host
                .loaded_page()
                .expect("adopted viewport document")
                .document_content_type()
                .to_owned();
            commit = Some((
                RendererMainDocumentCommit {
                    frame_id: id.to_owned(),
                    loader_id: loader,
                    url: state.document_url().to_string(),
                    unreachable_url: state.unreachable_url().map(ToString::to_string),
                    security_origin: host.document.security.security_origin().to_owned(),
                    secure_context_type: host.document.security.secure_context_type().to_owned(),
                    document_referrer: None,
                    timestamp: monotonic_timestamp_seconds(),
                    session_history_position: None,
                    browsing_context_group: None,
                },
                content_type,
            ));
        }
        let url_changed = host.committed_url() != Some(&state.navigation.url);
        if replaced || url_changed {
            host.document.commit_url(
                state.navigation.url.clone(),
                state.unreachable_url().is_some(),
            );
        }
        // The viewport watch can arrive before the ordered history commit.
        // Never write the incoming title into the previous Document's entry.
        let title_changed = if host
            .navigation_history
            .recorded_document
            .is_some_and(|(_, document)| document == state.document.document)
        {
            host.commit_document_title(state.navigation.title.clone())
        } else {
            host.document.commit_title(state.navigation.title.clone())
        };
        if replaced || url_changed || title_changed {
            let owner =
                CommandOwnerScope::for_page_target(&PageTargetIdentity::new(&context_id, id));
            let mut events = commit
                .map(|(commit, content_type)| {
                    crate::domains::page::main_document_commit_background_events(
                        conn,
                        &owner,
                        &commit,
                        &content_type,
                    )
                })
                .unwrap_or_default();
            events
                .extend(conn.target_info_changed_event_plan_for_observable_target(&context_id, id));
            if let Some(sender) = conn.background_event_sender() {
                for event in events {
                    let _ = sender.send(event);
                }
            }
        }
    }
}
