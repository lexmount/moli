use anyhow::Result;
use moli_core::page::{RendererPendingWindowClientFocus, RendererWindowDocumentSource};

use crate::conn::{
    BackgroundProtocolEvent, CdpConnection, PageTargetHostIdentity, PendingProtocolSchedulerWork,
    PreparedCommandWorkflow, ProtocolWorkflowDriver, RendererPageResidenceIdentity,
    TargetPageResidenceIdentity,
};
use crate::domains::command_output::CommandOutputPlan;
use crate::domains::target::activation::{PreparedTargetActivation, TargetActivationOutput};

pub(crate) struct WindowClientFocusOutput {
    page: TargetPageResidenceIdentity,
    renderer: RendererPageResidenceIdentity,
    request: RendererPendingWindowClientFocus,
}

impl WindowClientFocusOutput {
    pub(crate) fn publish(
        conn: &mut CdpConnection,
        source: Option<(TargetPageResidenceIdentity, RendererPageResidenceIdentity)>,
        request: RendererPendingWindowClientFocus,
    ) {
        let Some((page, renderer)) = source else {
            return;
        };
        let output = Self {
            page,
            renderer,
            request,
        };
        let Some((activation, guard)) = output.prepare(conn) else {
            return;
        };
        let target_id = guard.target_id.clone();
        let access = conn.protocol_state_access();
        let workflow = PreparedCommandWorkflow::new(move |mut context| async move {
            let mut driver = ProtocolWorkflowDriver::new(access);
            let result = activation.run(&mut driver).await;
            if let Err(error) = context.with_state(&mut driver, move |state, context| {
                let events = state.complete_window_client_focus(guard, result);
                context.context_mut().protocol_events_mut().extend(events);
            }) {
                tracing::debug!(%error, "WindowClient.focus completion failed");
            }
            context.complete(CommandOutputPlan::default())
        });
        PendingProtocolSchedulerWork::publish_workflow(conn, workflow, Some(target_id));
    }
}

pub(crate) struct WindowClientFocusActivationGuard {
    source: WindowClientFocusOutput,
    target_id: String,
    host: PageTargetHostIdentity,
}

impl WindowClientFocusOutput {
    fn target(&self, conn: &CdpConnection) -> Option<String> {
        if !self.request.is_current() {
            return None;
        }
        let context = conn.browser_context_by_id(self.page.browser_context_id())?;
        if !context.target_page_residence_is_current(&self.page) {
            return None;
        }
        let source_target = context.page_target(self.page.target_id()?)?;
        if source_target.closing
            || source_target
                .runtime_slot
                .loaded_page()
                .map(RendererPageResidenceIdentity::from_page)
                != Some(self.renderer)
            || source_target
                .runtime_slot
                .committed_renderer_document_binding()?
                .renderer_document_identity()
                != self.request.source_document
        {
            return None;
        }
        match &self.request.window {
            RendererWindowDocumentSource::RootFrame
            | RendererWindowDocumentSource::ChildFrame { .. } => {
                self.page.target_id().map(str::to_owned)
            }
            RendererWindowDocumentSource::LightweightPopup { popup_id, .. } => {
                context.target_id_for_popup_id(*popup_id).map(str::to_owned)
            }
        }
    }

    fn prepare(
        self,
        conn: &mut CdpConnection,
    ) -> Option<(PreparedTargetActivation, WindowClientFocusActivationGuard)> {
        let target_id = self.target(conn)?;
        let target = conn
            .browser_context_by_id(self.page.browser_context_id())?
            .page_target(&target_id)?;
        if target.closing {
            return None;
        }
        let host = target.host_identity();
        let activation = crate::domains::target::activation::prepare_target_activation_for_target(
            conn, &target_id,
        )
        .ok()??;
        Some((
            activation,
            WindowClientFocusActivationGuard {
                source: self,
                target_id,
                host,
            },
        ))
    }
}

impl WindowClientFocusActivationGuard {
    pub(crate) fn complete(
        self,
        conn: &mut CdpConnection,
        result: Result<TargetActivationOutput>,
    ) -> Vec<BackgroundProtocolEvent> {
        let current = self.source.target(conn).as_deref() == Some(self.target_id.as_str())
            && conn
                .browser_context_by_id(self.source.page.browser_context_id())
                .and_then(|context| context.page_target(&self.target_id))
                .is_some_and(|target| {
                    !target.closing && self.host.matches(&target.host_identity())
                });
        let (activated, events) = match result {
            Ok(output) => (current, output.finish(conn)),
            Err(error) => {
                tracing::debug!(%error,"WindowClient.focus browser activation failed");
                (false, Vec::new())
            }
        };
        self.source.request.finish(activated);
        events
    }
}
