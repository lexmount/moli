use super::ProtocolWorkflowState;
use crate::domains::input::file_chooser::{
    BidiFileDialogRoute, PreparedFileChooserActivation, ReadyBidiFileDialog,
};
use crate::{
    automation::DevToolsRemoteHandleId,
    conn::{
        BackgroundProtocolEvent, CommandDispatchContext, CommandOwnerScope,
        RendererOutputDependencies, TargetPageResidenceIdentity,
    },
};
use anyhow::Result;
use moli_core::page::{
    CompletedPageCommand, PendingPageCommand, RendererCommandTurnOutput,
    RendererDomBidiNodeSharedIdResolution, RendererPendingDownloadActivation,
    RendererPendingFileChooserActivation,
};

impl ProtocolWorkflowState<'_> {
    pub fn local_file_policy(&self) -> moli_fetch::LocalFilePolicy {
        self.connection.local_file_policy()
    }

    pub(crate) fn publish_input_step_output(
        self,
        mut context: CommandDispatchContext,
        target_id: Option<String>,
    ) -> RendererOutputDependencies {
        let dependencies = context.take_renderer_output_dependencies();
        context.extend_renderer_output_dependencies(dependencies.clone());
        let events = self
            .connection
            .finish_protocol_output_projection(context, target_id.clone());
        if !events.is_empty() {
            self.connection
                .publish_renderer_fenced_protocol_output_after(events, Vec::new(), target_id);
        }
        dependencies
    }

    pub(crate) fn input_page_is_current(
        &self,
        owner: &CommandOwnerScope,
        page_owner: &TargetPageResidenceIdentity,
        host: Option<&crate::conn::ProtocolPageHostScope>,
    ) -> bool {
        host.is_none_or(|host| host.is_current(self.connection))
            && self
                .connection
                .target_page_residence_identity_for_owner(owner)
                .as_ref()
                == Some(page_owner)
    }
    pub(crate) fn settle_input_page_command(
        self,
        owner: &TargetPageResidenceIdentity,
        host: Option<&crate::conn::ProtocolPageHostScope>,
        completed: CompletedPageCommand,
    ) -> RendererCommandTurnOutput {
        if host.is_some_and(|host| !host.is_current(self.connection)) {
            return completed.into_output();
        }
        self.connection
            .settle_page_command_turn_for_owner(owner, completed)
    }
    pub(crate) fn prepare_input_download(
        self,
        owner: &CommandOwnerScope,
        page_owner: &TargetPageResidenceIdentity,
        host: Option<&crate::conn::ProtocolPageHostScope>,
        activation: RendererPendingDownloadActivation,
    ) -> Result<Option<crate::conn::downloads::PreparedDownloadActivationDelivery>> {
        if !self.input_page_is_current(owner, page_owner, host) {
            return Ok(None);
        }
        self.connection
            .prepare_pending_download_activation_delivery(owner, activation, true)
            .map(Some)
    }
    pub(crate) fn project_input_file_chooser(
        self,
        owner: &CommandOwnerScope,
        page_owner: TargetPageResidenceIdentity,
        host: Option<&crate::conn::ProtocolPageHostScope>,
        activation: RendererPendingFileChooserActivation,
    ) -> Option<BackgroundProtocolEvent> {
        if host.is_some_and(|host| !host.is_current(self.connection)) {
            return None;
        }
        PreparedFileChooserActivation::capture(self.connection, owner, page_owner, activation)?
            .project(self.connection, owner, None)
    }
    pub(crate) fn start_input_file_chooser_query(
        self,
        route: &BidiFileDialogRoute,
        activation: &PreparedFileChooserActivation,
    ) -> Option<Result<PendingPageCommand>> {
        if !route.is_current(self.connection) {
            return None;
        }
        activation.start_query(self.connection, &route.owner)
    }
    pub(crate) fn finish_input_file_chooser_query(
        self,
        activation: &PreparedFileChooserActivation,
        completed: CompletedPageCommand,
    ) -> Result<RendererDomBidiNodeSharedIdResolution> {
        activation.finish_query(self.connection, completed)
    }
    pub(crate) fn start_input_file_chooser_binding(
        self,
        route: &BidiFileDialogRoute,
        activation: &PreparedFileChooserActivation,
        shared_id: String,
    ) -> Result<PendingPageCommand> {
        anyhow::ensure!(
            route.is_current(self.connection),
            "file dialog subscription ended"
        );
        activation.start_binding(self.connection, &route.owner, shared_id)
    }
    pub(crate) fn finish_input_file_chooser_binding(
        self,
        activation: &PreparedFileChooserActivation,
        completed: CompletedPageCommand,
    ) -> Result<()> {
        activation.finish_binding(self.connection, completed)
    }
    pub(crate) fn finish_bidi_file_dialog(
        self,
        route: BidiFileDialogRoute,
        sequence: u64,
        shared_id: Option<DevToolsRemoteHandleId>,
    ) {
        let conn = self.connection;
        let ready = conn
            .scheduler_state
            .bidi_file_dialogs
            .finish(&route, sequence, shared_id);
        if ready.is_empty() || !route.is_current(conn) {
            return;
        }
        for ReadyBidiFileDialog {
            activation,
            source,
            shared_id,
        } in ready
        {
            if activation.matches_source_document(conn) {
                let (backend_node_id, frame_id) = activation.node_reference();
                ProtocolWorkflowState::new(conn).register_webdriver_node_reference(
                    &route.owner,
                    shared_id.as_str().to_owned(),
                    backend_node_id,
                    Some(frame_id),
                    crate::automation::WebDriverNodeKind::Element,
                );
            }
            let Some(state) = conn.target_page_session_state_for_owner(&route.owner) else {
                return;
            };
            let event = activation.bidi_event(
                route.clone(),
                shared_id,
                state.bidi_file_chooser_owner.get_or_init(Default::default),
            );
            conn.publish_independent_output(vec![event], Vec::new(), None, source);
        }
    }
}

impl crate::conn::CdpConnection {
    pub(crate) fn admit_bidi_file_dialog(
        &mut self,
        route: &BidiFileDialogRoute,
        activation: PreparedFileChooserActivation,
        source: Option<moli_core::RendererOutputCursor>,
    ) -> u64 {
        self.scheduler_state
            .bidi_file_dialogs
            .admit(route, activation, source)
    }
}
