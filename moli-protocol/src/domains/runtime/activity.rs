use crate::conn::{CommandWorkflowContext, ProtocolWorkflowDriver};
use crate::domains::command_output::CommandOutputPlan;
use anyhow::Result;

use crate::domains::activity::{
    ProtocolOutputPayloads, ProtocolOutputProjectionContext, ProtocolOutputSink, ProtocolOutputSlot,
};
use crate::{
    conn::{BackgroundProtocolEvent, CdpConnection, CdpSessionRoute, CommandOwnerScope},
    domains::command_output::protocol_message_background_event_for_target,
    domains::runtime_context_events::{
        RuntimeContextProtocolEvent, apply_runtime_context_protocol_event_side_effects_typed,
        emit_runtime_context_protocol_background_event_typed,
        qualify_runtime_context_protocol_event_for_session_owner_typed,
    },
};
use moli_core::page::{
    RendererRuntimeInspectorMessage, RendererRuntimeInspectorMessageBatch,
    RendererRuntimeInspectorMessageResponseOrder,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RuntimePreparedOutputs {
    binding_call_batches: Vec<RuntimeBindingCallBatch>,
    inspector_message_batches: Vec<RuntimeInspectorMessageBatch>,
    post_response_inspector_message_batches: Vec<RuntimeInspectorMessageBatch>,
}

/// A binding invocation is a historical protocol observation, but its route is
/// the exact Page attachment that existed when the calls were taken.
///
/// Realm retirement does not erase a call that already happened. Page
/// replacement or session detach does invalidate the route, so the attachment
/// remains on the captured value until projection instead of being flattened
/// into a `sessionId` string early.
#[derive(Clone, Debug, PartialEq)]
struct RuntimeBindingCallBatch {
    attachment: crate::conn::TargetPageProtocolAttachmentIdentity,
    calls: Vec<crate::conn::RuntimeBindingCallEvent>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RuntimeInspectorMessageBatch {
    authority: RuntimeInspectorMessageAuthority,
    messages: Vec<RuntimeInspectorMessage>,
    /// Contexts created by this exact Inspector batch.
    ///
    /// BiDi preload-channel listeners are an owner action caused by the
    /// concrete `Runtime.executionContextCreated` fact. Keeping the ids beside
    /// that fact prevents child-frame activity from rescanning the live realm
    /// inventory and becoming a second lifecycle producer.
    created_execution_context_ids: Vec<i64>,
}

/// Projection authority for one prepared Inspector batch.
///
/// Document and Worker observations remain tied to their concrete attachment.
/// Terminal responses instead belong to the DevTools session that registered
/// their renderer call. This mirrors Chromium's browser-side call-id journal:
/// replacing a document does not invalidate a response which already won that
/// session correlation, but it never authorizes observations from the retired
/// document.
#[derive(Clone, Debug, PartialEq)]
enum RuntimeInspectorMessageAuthority {
    Page(crate::conn::TargetPageProtocolAttachmentIdentity),
    CurrentWorker(crate::conn::TargetWorkerProtocolAttachmentIdentity),
    SessionResponse {
        owner: CommandOwnerScope,
        expected_route: CdpSessionRoute,
    },
}

impl RuntimeInspectorMessageAuthority {
    fn session_id(&self) -> Option<&str> {
        match self {
            Self::Page(attachment) => attachment.session_id(),
            Self::CurrentWorker(attachment) => Some(attachment.session_id()),
            Self::SessionResponse { owner, .. } => owner.session_id(),
        }
    }

    fn permits_projection(&self, conn: &CdpConnection) -> bool {
        match self {
            Self::Page(attachment) => conn.target_page_output_attachment_is_current(attachment),
            Self::CurrentWorker(attachment) => attachment.is_current(),
            Self::SessionResponse {
                owner,
                expected_route,
            } => owner.resolve_route(conn).as_ref() == Some(expected_route),
        }
    }

    fn command_owner(&self) -> crate::conn::CommandOwnerScope {
        match self {
            Self::Page(attachment) => {
                crate::conn::CommandOwnerScope::for_page_attachment(attachment)
            }
            Self::CurrentWorker(attachment) => {
                CommandOwnerScope::for_session(attachment.session_id())
            }
            Self::SessionResponse { owner, .. } => owner.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum RuntimeInspectorMessage {
    Context(RuntimeContextProtocolEvent),
    Background(BackgroundProtocolEvent),
}

impl RuntimeInspectorMessage {
    fn from_renderer_message(
        message: RendererRuntimeInspectorMessage,
        target_id: Option<&str>,
    ) -> Self {
        match message {
            RendererRuntimeInspectorMessage::RuntimeContext(event) => {
                Self::Context(RuntimeContextProtocolEvent::from_restore_event(event))
            }
            RendererRuntimeInspectorMessage::Protocol(message) => Self::Background(
                protocol_message_background_event_for_target(message.into_payload(), target_id),
            ),
        }
    }

    fn created_execution_context_id(&self) -> Option<i64> {
        match self {
            Self::Context(RuntimeContextProtocolEvent::Created(event)) => event.context_id,
            Self::Context(RuntimeContextProtocolEvent::Destroyed(_))
            | Self::Context(RuntimeContextProtocolEvent::Cleared(_))
            | Self::Background(_) => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RuntimePreparedOutputSlot {
    outputs: RuntimePreparedOutputs,
}

pub(in crate::domains) const SLOT_RUNTIME_BINDING_CALLS: ProtocolOutputSlot =
    ProtocolOutputSlot::RuntimeBindingCalls;
pub(in crate::domains) const SLOT_RUNTIME_INSPECTOR_MESSAGES: ProtocolOutputSlot =
    ProtocolOutputSlot::RuntimeInspectorMessages;
pub(in crate::domains) const SLOT_RUNTIME_INSPECTOR_POST_RESPONSE_MESSAGES: ProtocolOutputSlot =
    ProtocolOutputSlot::RuntimeInspectorPostResponseMessages;

pub(in crate::domains) fn project_runtime_binding_calls(
    conn: &mut CdpConnection,
    context: &mut ProtocolOutputProjectionContext<'_>,
    prepared_outputs: &mut ProtocolOutputPayloads,
) {
    if let Some(batches) = prepared_outputs
        .runtime_mut()
        .and_then(RuntimePreparedOutputSlot::take_binding_call_batches)
    {
        for batch in batches {
            if !conn.target_page_output_attachment_is_current(&batch.attachment) {
                continue;
            }
            let session_id = batch.attachment.session_id().map(str::to_owned);
            context.command.protocol_events_mut().extend(
                batch
                    .calls
                    .into_iter()
                    .map(|call| call.into_background_protocol_event(session_id.as_deref())),
            );
        }
    }
}

pub(crate) struct PreparedRuntimeInspectorProjection {
    preloads: Vec<super::PreparedBidiPreloadChannelListeners>,
}

impl PreparedRuntimeInspectorProjection {
    pub(in crate::domains) fn take(
        conn: &mut CdpConnection,
        context: &mut CommandWorkflowContext,
        slot: ProtocolOutputSlot,
        payloads: &mut ProtocolOutputPayloads,
    ) -> Option<Self> {
        let runtime = payloads.runtime_mut()?;
        let batches = match slot {
            ProtocolOutputSlot::RuntimeInspectorMessages => runtime.take_inspector_messages(),
            ProtocolOutputSlot::RuntimeInspectorPostResponseMessages => {
                runtime.take_post_response_inspector_messages()
            }
            _ => unreachable!("only Runtime Inspector slots prepare these messages"),
        }?;
        let preloads = batches
            .into_iter()
            .flat_map(|batch| Self::begin_batch(conn, batch, context))
            .collect::<Vec<_>>();
        (!preloads.is_empty()).then_some(Self { preloads })
    }

    pub(crate) fn publish_preload_listeners(
        self,
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        source: moli_core::RendererOutputCursor,
    ) {
        let access = conn.protocol_state_access();
        let target = conn
            .target_owner_identity_for_owner(owner)
            .and_then(|(_, target)| target);
        let workflow = crate::conn::PreparedCommandWorkflow::new(move |mut context| async move {
            let mut driver = ProtocolWorkflowDriver::new(access);
            driver.replace_renderer_output_source(Some(source));
            match self.run(&mut driver, &mut context).await {
                Ok(()) => context.complete(CommandOutputPlan::default()),
                Err(error) => context.fail(CommandOutputPlan::error(-32000, error)),
            }
        });
        crate::conn::PendingProtocolSchedulerWork::publish_workflow(
            conn,
            workflow,
            target,
            Some(source),
        );
    }

    pub(crate) async fn run(
        self,
        driver: &mut ProtocolWorkflowDriver,
        context: &mut CommandWorkflowContext,
    ) -> Result<()> {
        for preload in self.preloads {
            let mut events = Vec::new();
            preload.run(driver, &mut events).await;
            let mut output = CommandOutputPlan::default();
            output.extend_background_events(events);
            context.retain_output(output);
        }
        Ok(())
    }

    pub(crate) fn begin_batch(
        conn: &mut CdpConnection,
        batch: RuntimeInspectorMessageBatch,
        context: &mut CommandWorkflowContext,
    ) -> Vec<super::PreparedBidiPreloadChannelListeners> {
        if !batch.authority.permits_projection(conn) {
            return Vec::new();
        }
        let owner = batch.authority.command_owner();
        let session = batch.authority.session_id().map(str::to_owned);
        let mut events = Vec::new();
        push_runtime_inspector_messages_for_session(
            conn,
            &mut events,
            batch.messages,
            session.as_deref(),
        );
        let mut output = CommandOutputPlan::default();
        output.extend_background_events(events);
        context.retain_output(output);
        batch
            .created_execution_context_ids
            .into_iter()
            .filter_map(|id| super::PreparedBidiPreloadChannelListeners::prepare(conn, &owner, id))
            .collect()
    }
}

impl RuntimePreparedOutputs {
    fn append_inspector_message(
        &mut self,
        order: RendererRuntimeInspectorMessageResponseOrder,
        authority: RuntimeInspectorMessageAuthority,
        message: RuntimeInspectorMessage,
    ) {
        let batches = match order {
            RendererRuntimeInspectorMessageResponseOrder::BeforeCommandResponse => {
                &mut self.inspector_message_batches
            }
            RendererRuntimeInspectorMessageResponseOrder::AfterCommandResponse => {
                &mut self.post_response_inspector_message_batches
            }
        };
        let created_execution_context_id = message.created_execution_context_id();
        if let Some(last) = batches.last_mut()
            && last.authority == authority
        {
            last.messages.push(message);
            if let Some(execution_context_id) = created_execution_context_id
                && !last
                    .created_execution_context_ids
                    .contains(&execution_context_id)
            {
                last.created_execution_context_ids
                    .push(execution_context_id);
            }
            return;
        }
        batches.push(RuntimeInspectorMessageBatch {
            authority,
            messages: vec![message],
            created_execution_context_ids: created_execution_context_id.into_iter().collect(),
        });
    }

    pub(crate) fn from_renderer_runtime_binding_call(
        conn: &CdpConnection,
        owner: &CommandOwnerScope,
        renderer_page: crate::conn::RendererPageResidenceIdentity,
        call: moli_core::page::PendingRuntimeBindingCall,
    ) -> Self {
        let Some(attachment) =
            conn.target_page_output_attachment_for_renderer_page(owner, renderer_page)
        else {
            return Self::default();
        };
        Self {
            binding_call_batches: vec![RuntimeBindingCallBatch {
                attachment,
                calls: vec![crate::conn::RuntimeBindingCallEvent::from_renderer_call(
                    call,
                )],
            }],
            inspector_message_batches: Vec::new(),
            post_response_inspector_message_batches: Vec::new(),
        }
    }

    pub(crate) fn from_page_renderer_runtime_inspector_message_batches(
        conn: &mut CdpConnection,
        source_owner: &CommandOwnerScope,
        renderer_page: crate::conn::RendererPageResidenceIdentity,
        source_batches: Vec<RendererRuntimeInspectorMessageBatch>,
    ) -> Self {
        let current_batches = conn.route_current_renderer_inspector_output_for_owner(
            source_owner,
            source_batches.clone(),
        );
        let observations_are_current = !current_batches.is_empty();
        let batches = if observations_are_current {
            current_batches
        } else {
            source_batches
        };
        let mut outputs = Self::default();
        for batch in batches
            .into_iter()
            .filter(|batch| !batch.messages.is_empty())
        {
            let Some(protocol_owner) = conn.renderer_inspector_protocol_owner_for_source(
                source_owner,
                batch.session.wire_session_id(),
            ) else {
                continue;
            };
            let attachment = conn
                .target_page_output_attachment_for_renderer_page(&protocol_owner, renderer_page);
            let can_project_observations = observations_are_current && attachment.is_some();
            // An admitted call still owes its original session a response
            // when its Document retires. New observations require the exact
            // installed or observed prepared Native Page above.
            let response_owner = attachment
                .as_ref()
                .map(CommandOwnerScope::for_page_attachment)
                .unwrap_or(protocol_owner);
            let response_route = response_owner.resolve_route(conn);
            let renderer_agent_attachment_id = batch.renderer_agent_attachment_id();
            let order = batch.command_response_order();
            for message in batch.messages {
                let is_terminal_response = matches!(
                    &message,
                    RendererRuntimeInspectorMessage::Protocol(message)
                        if message.renderer_call_id().is_some()
                );
                if is_terminal_response {
                    let Some(expected_route) = response_route.clone() else {
                        continue;
                    };
                    let mut response = vec![message];
                    conn.restore_frontend_command_ids_in_devtools_session_output_for_owner(
                        &response_owner,
                        renderer_agent_attachment_id,
                        &mut response,
                    );
                    let Some(response) = response.pop() else {
                        continue;
                    };
                    let response = RuntimeInspectorMessage::from_renderer_message(
                        response,
                        expected_route.target_id(),
                    );
                    outputs.append_inspector_message(
                        order,
                        RuntimeInspectorMessageAuthority::SessionResponse {
                            owner: response_owner.clone(),
                            expected_route,
                        },
                        response,
                    );
                    continue;
                }
                if can_project_observations && let Some(attachment) = attachment.as_ref() {
                    outputs.append_inspector_message(
                        order,
                        RuntimeInspectorMessageAuthority::Page(attachment.clone()),
                        RuntimeInspectorMessage::from_renderer_message(
                            message,
                            attachment.page_owner().target_id(),
                        ),
                    );
                }
            }
        }
        outputs
    }

    pub(crate) fn from_worker_renderer_runtime_inspector_message_batch(
        conn: &mut CdpConnection,
        residence: moli_core::RendererOutputResidenceIdentity,
        batch: &RendererRuntimeInspectorMessageBatch,
    ) -> Self {
        let Some(session_id) = batch.session.wire_session_id() else {
            return Self::default();
        };
        let Some(attachment) =
            conn.worker_protocol_attachment_identity_for_renderer_output(session_id, residence)
        else {
            return Self::default();
        };
        let response_owner = CommandOwnerScope::for_session(session_id);
        let Some(response_route) = response_owner.resolve_route(conn) else {
            return Self::default();
        };
        let target_id = attachment.target_id().to_owned();
        let mut outputs = Self::default();
        let order = batch.command_response_order();
        for message in batch.messages.clone() {
            let is_terminal_response = matches!(
                &message,
                RendererRuntimeInspectorMessage::Protocol(message)
                    if message.renderer_call_id().is_some()
            );
            if is_terminal_response {
                let mut response = vec![message];
                conn.restore_frontend_command_ids_in_devtools_session_output_for_owner(
                    &response_owner,
                    None,
                    &mut response,
                );
                let Some(response) = response.pop() else {
                    continue;
                };
                outputs.append_inspector_message(
                    order,
                    RuntimeInspectorMessageAuthority::SessionResponse {
                        owner: response_owner.clone(),
                        expected_route: response_route.clone(),
                    },
                    RuntimeInspectorMessage::from_renderer_message(response, Some(&target_id)),
                );
                continue;
            }
            outputs.append_inspector_message(
                order,
                RuntimeInspectorMessageAuthority::CurrentWorker(attachment.clone()),
                RuntimeInspectorMessage::from_renderer_message(message, Some(&target_id)),
            );
        }
        outputs
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.binding_call_batches.extend(other.binding_call_batches);
        self.inspector_message_batches
            .extend(other.inspector_message_batches);
        self.post_response_inspector_message_batches
            .extend(other.post_response_inspector_message_batches);
    }

    pub(in crate::domains) fn is_empty(&self) -> bool {
        self.binding_call_batches.is_empty()
            && self.inspector_message_batches.is_empty()
            && self.post_response_inspector_message_batches.is_empty()
    }

    pub(in crate::domains) fn append_to_output_sink(
        self,
        sink: &mut (impl ProtocolOutputSink + ?Sized),
    ) {
        if !self.binding_call_batches.is_empty() {
            sink.push_produced_slot(SLOT_RUNTIME_BINDING_CALLS);
        }
        if !self.inspector_message_batches.is_empty() {
            sink.push_produced_slot(SLOT_RUNTIME_INSPECTOR_MESSAGES);
        }
        if !self.post_response_inspector_message_batches.is_empty() {
            sink.push_produced_slot(SLOT_RUNTIME_INSPECTOR_POST_RESPONSE_MESSAGES);
        }
        if !self.is_empty() {
            sink.push_prepared_payload(RuntimePreparedOutputSlot::from_outputs(self).into());
        }
    }

    #[cfg(test)]
    pub(crate) fn from_runtime_binding_calls_for_test(
        attachment: crate::conn::TargetPageProtocolAttachmentIdentity,
        calls: Vec<crate::conn::RuntimeBindingCallEvent>,
    ) -> Self {
        Self {
            binding_call_batches: vec![RuntimeBindingCallBatch { attachment, calls }],
            inspector_message_batches: Vec::new(),
            post_response_inspector_message_batches: Vec::new(),
        }
    }
}

impl RuntimePreparedOutputSlot {
    pub(crate) fn from_outputs(outputs: RuntimePreparedOutputs) -> Self {
        Self { outputs }
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.outputs.extend(other.outputs);
    }

    fn take_binding_call_batches(&mut self) -> Option<Vec<RuntimeBindingCallBatch>> {
        (!self.outputs.binding_call_batches.is_empty())
            .then(|| std::mem::take(&mut self.outputs.binding_call_batches))
    }

    fn take_inspector_messages(&mut self) -> Option<Vec<RuntimeInspectorMessageBatch>> {
        (!self.outputs.inspector_message_batches.is_empty())
            .then(|| std::mem::take(&mut self.outputs.inspector_message_batches))
    }

    fn take_post_response_inspector_messages(
        &mut self,
    ) -> Option<Vec<RuntimeInspectorMessageBatch>> {
        (!self
            .outputs
            .post_response_inspector_message_batches
            .is_empty())
        .then(|| std::mem::take(&mut self.outputs.post_response_inspector_message_batches))
    }
}

fn push_runtime_inspector_messages_for_session(
    conn: &mut CdpConnection,
    out: &mut Vec<BackgroundProtocolEvent>,
    messages: Vec<RuntimeInspectorMessage>,
    session_id: Option<&str>,
) {
    for message in messages {
        match message {
            RuntimeInspectorMessage::Context(mut event) => {
                qualify_runtime_context_protocol_event_for_session_owner_typed(
                    conn, &mut event, session_id,
                );
                apply_runtime_context_protocol_event_side_effects_typed(conn, &event, session_id);
                emit_runtime_context_protocol_background_event_typed(out, event, session_id);
            }
            RuntimeInspectorMessage::Background(mut event) => {
                event.ensure_protocol_session_id(session_id);
                out.push(event);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use moli_core::page::{
        DevToolsSessionKey, RendererAgentAttachmentId, RendererRuntimeInspectorMessage,
        RendererRuntimeInspectorMessageBatch,
    };
    use moli_page_types::RendererInspectorResponseDelivery;
    use serde_json::Value;
    use serde_json::json;

    use crate::automation::AutomationEvent;
    use crate::conn::{BrowserContext, CdpConnection, CommandDispatchContext, CommandOwnerScope};
    use crate::domains::activity::{ProtocolOutputPayloads, ProtocolOutputProjectionContext};
    use crate::testing::TestContext;

    use super::{RuntimePreparedOutputSlot, RuntimePreparedOutputs};

    fn renderer_messages(messages: Vec<Value>) -> Vec<RendererRuntimeInspectorMessage> {
        messages
            .into_iter()
            .map(RendererRuntimeInspectorMessage::from_v8_inspector_message)
            .collect()
    }

    #[test]
    fn runtime_binding_event_preserves_renderer_realm_identity() {
        let source = moli_core::page::RuntimeBindingCallSourceIdentity::new(17, 29);
        let event = crate::conn::RuntimeBindingCallEvent::from_renderer_call(
            moli_core::page::PendingRuntimeBindingCall {
                source,
                name: "realmBound".to_owned(),
                payload: "payload".to_owned(),
                execution_context_id: 77,
            },
        );

        assert_eq!(
            event.source(),
            source,
            "protocol preparation must retain the renderer realm generation instead of reconstructing it from current context state"
        );
    }

    async fn load_document(ctx: &mut TestContext, html: &str) {
        let mut bc = BrowserContext::new("BID-1".into());
        bc.set_active_target_id("TID-1".to_owned());
        bc.set_committed_url_for_test("data:text/html,runtime-backlog-test".to_owned());
        bc.attach_active_session("SID-1".to_owned());
        let page = ctx
            .build_fixture_page(&format!("data:text/html,{html}"))
            .await
            .expect("test page should load");
        let _ = bc
            .active_page_target_mut()
            .runtime_slot
            .replace_loaded_page(Some(page));
        ctx.with_fixture(|conn| conn.install_browser_context_fixture_for_test(bc));
    }

    fn runtime_binding_attachment_fixture() -> (
        CdpConnection,
        crate::conn::TargetPageProtocolAttachmentIdentity,
    ) {
        let mut conn = CdpConnection::default();
        let mut browser_context = BrowserContext::new("BID-1".to_owned());
        browser_context.set_active_target_id("TID-1");
        browser_context.attach_active_session("SID-1");
        browser_context
            .active_page_target_mut()
            .runtime_slot
            .set_page_attachment_id_for_test(1);
        conn.install_browser_context_fixture_for_test(browser_context);
        let attachment = conn
            .target_page_protocol_attachment_identity_for_session(Some("SID-1"))
            .expect("exact Runtime binding attachment");
        (conn, attachment)
    }

    fn runtime_binding_outputs(
        attachment: crate::conn::TargetPageProtocolAttachmentIdentity,
        payload: &str,
    ) -> RuntimePreparedOutputs {
        RuntimePreparedOutputs::from_runtime_binding_calls_for_test(
            attachment,
            vec![crate::conn::RuntimeBindingCallEvent::new_for_test(
                17,
                29,
                "preparedBinding",
                payload,
                77,
            )],
        )
    }

    fn prepared_runtime_binding_calls(
        attachment: crate::conn::TargetPageProtocolAttachmentIdentity,
    ) -> ProtocolOutputPayloads {
        ProtocolOutputPayloads::from_slot(RuntimePreparedOutputSlot::from_outputs(
            runtime_binding_outputs(attachment, "prepared-payload"),
        ))
    }

    fn renderer_inspector_outputs(
        conn: &mut CdpConnection,
        source_session_id: Option<&str>,
        renderer_inspector_session_id: Option<&str>,
        messages: Vec<Value>,
    ) -> RuntimePreparedOutputs {
        let owner = match source_session_id {
            Some(session_id) => CommandOwnerScope::for_session(session_id),
            None => CommandOwnerScope::capture(conn, None),
        };
        let session = renderer_inspector_session_id
            .map_or(DevToolsSessionKey::Primary, |session_id| {
                DevToolsSessionKey::Attached(session_id.to_owned())
            });
        let agent_token = conn
            .runtime_session_owner_slot_for_owner(&owner)
            .expect("runtime owner slot")
            .current_renderer_attachment()
            .expect("current renderer attachment")
            .agent_token();
        let batches = vec![RendererRuntimeInspectorMessageBatch::new(
            agent_token,
            session,
            renderer_messages(messages),
        )];
        let renderer_page = inspector_fixture_page(conn, &owner);
        RuntimePreparedOutputs::from_page_renderer_runtime_inspector_message_batches(
            conn,
            &owner,
            renderer_page,
            batches,
        )
    }

    fn inspector_fixture_page(
        conn: &CdpConnection,
        owner: &CommandOwnerScope,
    ) -> crate::conn::RendererPageResidenceIdentity {
        crate::conn::RendererPageResidenceIdentity::from_page(
            conn.runtime_session_owner_slot_for_owner(owner)
                .and_then(|slot| slot.loaded_page())
                .expect("Inspector fixture retains its Native Page"),
        )
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn renderer_inspector_batches_keep_their_command_response_side() {
        let mut ctx = TestContext::new();
        load_document(&mut ctx, "<!doctype html><main>batch order</main>").await;
        let agent_token = ctx.with_fixture(|conn| {
            conn.runtime_session_owner_slot(Some("SID-1"))
                .expect("runtime owner slot")
                .current_renderer_attachment()
                .expect("current renderer attachment")
                .agent_token()
        });
        let session = DevToolsSessionKey::Primary;
        let batches = vec![
            RendererRuntimeInspectorMessageBatch::new(
                agent_token,
                session.clone(),
                renderer_messages(vec![json!({
                    "method": "Debugger.scriptParsed",
                    "params": {"scriptId": "1"},
                })]),
            ),
            RendererRuntimeInspectorMessageBatch::new_after_command_response(
                agent_token,
                session,
                renderer_messages(vec![
                    json!({"method": "Debugger.resumed", "params": {}}),
                    json!({"method": "Debugger.paused", "params": {"callFrames": []}}),
                ]),
            ),
        ];

        let outputs = ctx.with_fixture(|conn| {
            let renderer_page =
                inspector_fixture_page(conn, &CommandOwnerScope::for_session("SID-1"));
            RuntimePreparedOutputs::from_page_renderer_runtime_inspector_message_batches(
                conn,
                &CommandOwnerScope::for_session("SID-1"),
                renderer_page,
                batches,
            )
        });

        assert_eq!(outputs.inspector_message_batches.len(), 1);
        assert_eq!(outputs.post_response_inspector_message_batches.len(), 1);
        assert_eq!(
            outputs.post_response_inspector_message_batches[0]
                .messages
                .len(),
            2
        );
    }

    async fn drain_runtime_inspector_outputs(
        ctx: &mut TestContext,
        outputs: RuntimePreparedOutputs,
    ) -> Vec<crate::conn::BackgroundProtocolEvent> {
        let payloads =
            ProtocolOutputPayloads::from_slot(RuntimePreparedOutputSlot::from_outputs(outputs));
        let prepared = crate::domains::activity::PreparedProtocolOutputs::from_slots_for_test(
            [crate::domains::activity::ProtocolOutputSlot::RuntimeInspectorMessages],
            payloads,
        );
        let owner = ctx.with_fixture(|conn| CommandOwnerScope::capture(conn, None));
        let mut command = CommandDispatchContext::default();
        ctx.project_fixture_outputs(prepared, owner, &mut command)
            .await
            .unwrap();
        command.take_protocol_events()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retired_attachment_keeps_only_the_exact_terminal_session_response() {
        let mut ctx = TestContext::new();
        load_document(&mut ctx, "<!doctype html><main>replacement</main>").await;
        let current = ctx.with_fixture(|conn| {
            conn.runtime_session_owner_slot(Some("SID-1"))
                .expect("loaded target runtime")
                .current_renderer_attachment()
                .expect("current renderer attachment")
        });
        let retired_attachment = RendererAgentAttachmentId::allocate();
        assert_ne!(retired_attachment, current.id());

        let frontend = crate::conn::ParsedCdpCommand::parse_str(
            r#"{"id":901001,"method":"Runtime.evaluate","sessionId":"SID-1","params":{"expression":"({ stale: true })"}}"#,
        )
        .expect("frontend Runtime command");
        let prepared = ctx.with_fixture(|conn| {
            conn.try_register_renderer_call_for_session_owner(
                Some("SID-1"),
                901_001,
                Some(retired_attachment),
                crate::conn::RendererCommandDescriptor::from_frontend_policy(
                    frontend.json().to_owned(),
                    frontend.renderer_policy(),
                    RendererInspectorResponseDelivery::SessionSink,
                ),
            )
            .expect("retired renderer call correlation")
        });
        let correlation = prepared.correlation();
        drop(prepared);

        let mut batch = RendererRuntimeInspectorMessageBatch::new(
            current.agent_token(),
            DevToolsSessionKey::Primary,
            renderer_messages(vec![
                json!({
                    "method": "Runtime.consoleAPICalled",
                    "params": {"type": "log", "args": [], "executionContextId": 1},
                }),
                json!({
                    "id": correlation.renderer_call_id().get(),
                    "result": {
                        "result": {"type": "object", "objectId": "retired-object"}
                    },
                }),
            ]),
        );
        batch.bind_renderer_agent_attachment(retired_attachment);

        let outputs = ctx.with_fixture(|conn| {
            let renderer_page =
                inspector_fixture_page(conn, &CommandOwnerScope::for_session("SID-1"));
            RuntimePreparedOutputs::from_page_renderer_runtime_inspector_message_batches(
                conn,
                &CommandOwnerScope::for_session("SID-1"),
                renderer_page,
                vec![batch],
            )
        });
        let outputs_after_detach = outputs.clone();
        let events = drain_runtime_inspector_outputs(&mut ctx, outputs)
            .await
            .into_iter()
            .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
            .collect::<Vec<_>>();

        assert_eq!(events.len(), 1, "retired notifications must be discarded");
        assert_eq!(events[0]["id"], json!(901_001));
        assert_eq!(events[0]["sessionId"], json!("SID-1"));
        ctx.with_fixture(|conn| {
            assert!(
                conn.renderer_runtime_command_cause_for_frontend(Some("SID-1"), 901_001)
                    .is_none(),
                "the accepted terminal response must consume its exact correlation"
            )
        });

        ctx.with_fixture(|conn| {
            assert_eq!(
                conn.browser_context
                    .as_mut()
                    .expect("browser context")
                    .detach_active_session()
                    .as_deref(),
                Some("SID-1"),
            )
        });
        ctx.with_fixture(|conn| conn.rollback_attached_session_without_event("SID-1"));
        assert!(
            drain_runtime_inspector_outputs(&mut ctx, outputs_after_detach)
                .await
                .is_empty(),
            "terminal authority may outlive its Page, but not its protocol session binding",
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_backlog_batch_ignores_prequeued_inspector_registry() {
        let mut ctx = TestContext::new();
        load_document(
            &mut ctx,
            "<!doctype html><script>console.warn('runtime backlog')</script>",
        )
        .await;

        ctx.with_fixture(|conn| {
            let bc = {
                conn.browser_context
                    .as_mut()
                    .expect("browser context should be loaded")
            };
            bc.active_page_target_mut().devtools_sessions
                [moli_page_types::DevToolsSessionKey::Primary]
                .console_output_session_state
                .console_enabled = true;
            bc.active_page_target_mut().devtools_sessions
                [moli_page_types::DevToolsSessionKey::Primary]
                .page_session_state
                .log_enabled = true;
            bc.active_page_target_mut().devtools_sessions
                [moli_page_types::DevToolsSessionKey::Primary]
                .runtime_session_state
                .runtime_frontend_enabled = true;
        });
        ctx.with_fixture(|conn| conn.register_pending_inspector_await(900_199, Some("SID-1")));

        ctx.with_fixture(|conn| {
            assert!(
                conn.has_pending_inspector_awaits_for_session_owner(Some("SID-1")),
                "the pending registry remains diagnostic state, not a prequeued activity output"
            )
        });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_binding_drain_consumes_prepared_events_without_page_readback() {
        let (mut conn, attachment) = runtime_binding_attachment_fixture();
        let owner = crate::conn::CommandOwnerScope::for_session("SID-drain-current");
        let mut command_context = CommandDispatchContext::default();
        let mut context = ProtocolOutputProjectionContext::new(&owner, &mut command_context);
        let mut prepared = prepared_runtime_binding_calls(attachment);

        super::project_runtime_binding_calls(&mut conn, &mut context, &mut prepared);
        let out = context
            .command
            .take_protocol_events()
            .into_iter()
            .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
            .collect::<Vec<_>>();

        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["method"], json!("Runtime.bindingCalled"));
        assert_eq!(out[0]["params"]["payload"], json!("prepared-payload"));
        assert_eq!(
            out[0]["sessionId"],
            json!("SID-1"),
            "captured binding output must retain its capture-time attachment instead of following the contextual projection session"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_binding_drain_discards_a_replaced_page_attachment() {
        let (mut conn, attachment) = runtime_binding_attachment_fixture();
        let mut prepared = prepared_runtime_binding_calls(attachment);
        conn.runtime_session_owner_slot_mut(Some("SID-1"))
            .expect("Runtime binding target")
            .replace_page_attachment_id_for_test();
        let owner = crate::conn::CommandOwnerScope::for_session("SID-1");
        let mut command_context = CommandDispatchContext::default();
        let mut context = ProtocolOutputProjectionContext::new(&owner, &mut command_context);

        super::project_runtime_binding_calls(&mut conn, &mut context, &mut prepared);

        assert!(
            context.command.take_protocol_events().is_empty(),
            "a binding call captured from the old Page must not leak through a replacement attachment"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_binding_drain_authorizes_each_prepared_attachment_independently() {
        let (mut conn, retired_attachment) = runtime_binding_attachment_fixture();
        let mut outputs = runtime_binding_outputs(retired_attachment, "retired-page");
        conn.runtime_session_owner_slot_mut(Some("SID-1"))
            .expect("Runtime binding target")
            .replace_page_attachment_id_for_test();
        let current_attachment = conn
            .target_page_protocol_attachment_identity_for_session(Some("SID-1"))
            .expect("replacement Runtime binding attachment");
        outputs.extend(runtime_binding_outputs(
            current_attachment,
            "replacement-page",
        ));
        let mut prepared =
            ProtocolOutputPayloads::from_slot(RuntimePreparedOutputSlot::from_outputs(outputs));
        let owner = crate::conn::CommandOwnerScope::for_session("SID-unrelated-drain");
        let mut command_context = CommandDispatchContext::default();
        let mut context = ProtocolOutputProjectionContext::new(&owner, &mut command_context);

        super::project_runtime_binding_calls(&mut conn, &mut context, &mut prepared);
        let events = context
            .command
            .take_protocol_events()
            .into_iter()
            .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
            .collect::<Vec<_>>();

        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["params"]["payload"], json!("replacement-page"));
        assert_eq!(events[0]["sessionId"], json!("SID-1"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_binding_drain_discards_a_detached_protocol_session() {
        let (mut conn, attachment) = runtime_binding_attachment_fixture();
        let mut prepared = prepared_runtime_binding_calls(attachment);
        assert_eq!(
            conn.browser_context
                .as_mut()
                .expect("browser context")
                .detach_active_session()
                .as_deref(),
            Some("SID-1"),
        );
        conn.rollback_attached_session_without_event("SID-1");
        let owner = crate::conn::CommandOwnerScope::capture(&conn, None);
        let mut command_context = CommandDispatchContext::default();
        let mut context = ProtocolOutputProjectionContext::new(&owner, &mut command_context);

        super::project_runtime_binding_calls(&mut conn, &mut context, &mut prepared);

        assert!(
            context.command.take_protocol_events().is_empty(),
            "detached Runtime sessions must not leave a prepared binding event route"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_inspector_activity_uses_capture_time_attachment() {
        let mut ctx = TestContext::new();
        load_document(&mut ctx, "<!doctype html><main>capture</main>").await;
        let outputs = ctx.with_fixture(|conn| {
            renderer_inspector_outputs(
                conn,
                Some("SID-1"),
                None,
                vec![json!({
                    "method": "Runtime.consoleAPICalled",
                    "params": {
                        "type": "log",
                        "args": [{ "type": "string", "value": "runtime sidecar" }],
                        "executionContextId": 7
                    }
                })],
            )
        });
        let events = drain_runtime_inspector_outputs(&mut ctx, outputs).await;

        assert_eq!(events.len(), 1);
        let (message, automation_event) = events.into_iter().next().unwrap().into_parts();
        assert_eq!(message["method"], json!("Runtime.consoleAPICalled"));
        assert_eq!(message["sessionId"], json!("SID-1"));
        assert_eq!(message["params"]["executionContextId"], json!(7));
        let Some(AutomationEvent::RuntimeConsoleApiCalled(event)) = automation_event else {
            panic!("expected RuntimeConsoleApiCalled sidecar");
        };
        assert_eq!(event.text, "runtime sidecar");
        assert_eq!(
            event.target_id.as_ref().map(|target_id| target_id.as_str()),
            Some("TID-1"),
            "the automation sidecar must retain the capture-time Page target"
        );
        assert_eq!(event.execution_context_id, Some(7));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_inspector_activity_discards_replaced_page_output() {
        let mut ctx = TestContext::new();
        load_document(&mut ctx, "<!doctype html><main>old</main>").await;
        let outputs = ctx.with_fixture(|conn| {
            renderer_inspector_outputs(
                conn,
                Some("SID-1"),
                None,
                vec![json!({
                    "method": "Debugger.scriptParsed",
                    "params": { "scriptId": "old-page" }
                })],
            )
        });
        ctx.with_fixture(|conn| {
            conn.runtime_session_owner_slot_mut(Some("SID-1"))
                .expect("Runtime inspector target")
                .replace_page_attachment_id_for_test()
        });
        let events = drain_runtime_inspector_outputs(&mut ctx, outputs).await;

        assert!(
            events.is_empty(),
            "an inspector response captured from an old Page attachment must not reach its replacement"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_inspector_activity_discards_detached_attachment() {
        let mut ctx = TestContext::new();
        load_document(&mut ctx, "<!doctype html><main>detach</main>").await;
        let outputs = ctx.with_fixture(|conn| {
            renderer_inspector_outputs(
                conn,
                Some("SID-1"),
                None,
                vec![json!({
                    "method": "Runtime.consoleAPICalled",
                    "params": {}
                })],
            )
        });
        ctx.with_fixture(|conn| {
            assert_eq!(
                conn.browser_context
                    .as_mut()
                    .expect("browser context")
                    .detach_active_session()
                    .as_deref(),
                Some("SID-1"),
            )
        });
        ctx.with_fixture(|conn| conn.rollback_attached_session_without_event("SID-1"));
        let events = drain_runtime_inspector_outputs(&mut ctx, outputs).await;

        assert!(
            events.is_empty(),
            "detaching the capture-time session must retire its prepared inspector output route"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_inspector_activity_preserves_attached_renderer_route() {
        let mut ctx = TestContext::new();
        load_document(&mut ctx, "<!doctype html><main>attached</main>").await;
        ctx.with_fixture(|conn| {
            assert!({
                conn.browser_context
                    .as_mut()
                    .expect("browser context")
                    .assign_attached_session_to_target("TID-1", "SID-attached".to_owned())
            })
        });
        ctx.with_fixture(|conn| conn.commit_declared_session_fixtures_for_test());
        let outputs = ctx.with_fixture(|conn| {
            renderer_inspector_outputs(
                conn,
                Some("SID-1"),
                Some("SID-attached"),
                vec![json!({
                    "method": "Debugger.scriptParsed",
                    "params": { "scriptId": "attached-session" }
                })],
            )
        });
        let events = drain_runtime_inspector_outputs(&mut ctx, outputs)
            .await
            .into_iter()
            .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
            .collect::<Vec<_>>();

        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["method"], json!("Debugger.scriptParsed"));
        assert_eq!(
            events[0]["sessionId"],
            json!("SID-attached"),
            "an attached renderer inspector batch must retain its own session instead of following the source or drain session"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn runtime_inspector_activity_authorizes_each_page_batch_independently() {
        let mut ctx = TestContext::new();
        load_document(&mut ctx, "<!doctype html><main>first</main>").await;
        let mut outputs = ctx.with_fixture(|conn| {
            renderer_inspector_outputs(
                conn,
                Some("SID-1"),
                None,
                vec![json!({
                    "method": "Debugger.scriptParsed",
                    "params": { "scriptId": "old-page" }
                })],
            )
        });
        ctx.with_fixture(|conn| {
            conn.runtime_session_owner_slot_mut(Some("SID-1"))
                .expect("Runtime inspector target")
                .replace_page_attachment_id_for_test()
        });
        outputs.extend(ctx.with_fixture(|conn| {
            renderer_inspector_outputs(
                conn,
                Some("SID-1"),
                None,
                vec![json!({
                    "method": "Debugger.scriptParsed",
                    "params": { "scriptId": "replacement-page" }
                })],
            )
        }));
        let events = drain_runtime_inspector_outputs(&mut ctx, outputs)
            .await
            .into_iter()
            .filter_map(crate::conn::BackgroundProtocolEvent::into_wire_message)
            .collect::<Vec<_>>();

        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0]["params"]["scriptId"],
            json!("replacement-page"),
            "one captured slot must validate each capture-time Page attachment instead of authorizing the whole slot from projection context"
        );
        assert_eq!(events[0]["sessionId"], json!("SID-1"));
    }
}
