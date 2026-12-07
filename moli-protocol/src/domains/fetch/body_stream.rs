use anyhow::Result;

use crate::conn::{
    CdpConnection, Cmd, CommandOwnerScope, CompletedDocumentBodyRead, PageTargetIdentity,
    PendingDocumentBodyRead, PendingProtocolSchedulerWork, PreparedCommandWorkflow,
};
use crate::domains::command_output::CommandOutputPlan;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use serde_json::json;
use tokio::sync::oneshot;

use super::params::RequestIdParam;
use super::state::{
    mark_pending_subresource_response_body_taken_as_stream_for_action_session,
    pending_request_action_output_plan, pending_subresource_response_request_for_action_session,
};
use super::{FetchCommandTaskStep, PendingFetchCommandDispatch, PendingFetchCommandOperation};

const RESPONSE_BODY_NOT_AVAILABLE_AFTER_STREAM_TAKEN: &str =
    "Can only get response body on requests captured after headers received.";

pub(super) struct FetchResponseBodySource {
    request_id: String,
    action_session_id: Option<String>,
    host: Option<crate::conn::ProtocolPageHostScope>,
    body: crate::conn::ProtocolResponseBody,
}

impl FetchResponseBodySource {
    fn capture(
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
        request_id: &str,
    ) -> Result<Option<Self>, CommandOutputPlan> {
        let Some(pending) = pending_subresource_response_request_for_action_session(
            conn,
            owner,
            owner.session_id(),
            request_id,
        ) else {
            return Ok(None);
        };
        if pending.response_chain.body_taken_as_stream {
            return Err(CommandOutputPlan::error(
                -32000,
                FetchBodyReadError::StreamTaken,
            ));
        }
        Ok(Some(Self {
            request_id: request_id.to_owned(),
            action_session_id: owner.session_id().map(str::to_owned),
            host: crate::conn::ProtocolPageHostScope::capture(conn, owner).ok(),
            body: response_body_source(&pending),
        }))
    }

    fn is_current(&self, conn: &mut CdpConnection, owner: &CommandOwnerScope) -> bool {
        self.host.as_ref().is_none_or(|host| host.is_current(conn))
            && pending_subresource_response_request_for_action_session(
                conn,
                owner,
                self.action_session_id.as_deref(),
                &self.request_id,
            )
            .is_some_and(|pending| {
                !pending.response_chain.body_taken_as_stream
                    && response_body_source(&pending).same_storage(&self.body)
            })
    }
}

fn response_body_source(
    pending: &crate::conn::PendingSubresourceFetchResponseRequest,
) -> crate::conn::ProtocolResponseBody {
    if let Some(replacement) = &pending.response_chain.replacement {
        return replacement.clone().into();
    }
    match pending.residence.native_response_body() {
        Some(body) => crate::conn::ProtocolResponseBody::Network(body.clone()),
        None => pending.response_body.clone().into(),
    }
}

pub(super) enum PreparedFetchBodyRead {
    DocumentReply(oneshot::Receiver<CommandOutputPlan>),
    ResponseBody {
        body: FetchResponseBodySource,
        limit: usize,
    },
}

pub(super) enum CompletedFetchBodyRead {
    DocumentReply(CommandOutputPlan),
    ResponseBody {
        body: FetchResponseBodySource,
        result: Result<serde_json::Value>,
    },
}

impl PreparedFetchBodyRead {
    pub(super) async fn run(self) -> CompletedFetchBodyRead {
        match self {
            Self::DocumentReply(reply) => {
                CompletedFetchBodyRead::DocumentReply(reply.await.unwrap_or_else(|_| {
                    CommandOutputPlan::error(-32000, FetchBodyReadError::RequestNotFound)
                }))
            }
            Self::ResponseBody { body, limit } => {
                let result = match body.body.clone().materialize(limit).await {
                    Ok(body) => {
                        body.process_in_worker(move |body| {
                            Ok(response_body_result(body.materialize_bytes_limited(limit)?))
                        })
                        .await
                    }
                    Err(error) => Err(error),
                };
                CompletedFetchBodyRead::ResponseBody { body, result }
            }
        }
    }
}

impl CompletedFetchBodyRead {
    pub(super) fn finish(
        self,
        conn: &mut CdpConnection,
        owner: &CommandOwnerScope,
    ) -> CommandOutputPlan {
        match self {
            Self::DocumentReply(reply) => reply,
            Self::ResponseBody { body, result } => {
                if !body.is_current(conn, owner) {
                    return CommandOutputPlan::error(-32000, FetchBodyReadError::RequestNotFound);
                }
                match result {
                    Ok(value) => CommandOutputPlan::result(value),
                    Err(error) => CommandOutputPlan::error(-32000, error),
                }
            }
        }
    }
}

pub(super) fn start_get_response_body_command(
    conn: &mut CdpConnection,
    cmd: &Cmd<'_>,
) -> FetchCommandTaskStep {
    let owner = CommandOwnerScope::capture(conn, cmd.session_id);
    let params: RequestIdParam = match cmd.get_params() {
        Ok(Some(params)) => params,
        _ => {
            return FetchCommandTaskStep::Complete(CommandOutputPlan::error(
                -32602,
                FetchBodyReadError::InvalidParams,
            ));
        }
    };
    if is_redirecting_document_response(conn, &owner, &params.request_id) {
        return FetchCommandTaskStep::Complete(redirect_body_error());
    }
    let limit = conn.response_body_materialize_limit();
    let prepared =
        match conn.start_pending_fetch_response_body_read_for_owner(&owner, &params.request_id) {
            Some((read, target)) => start_document_body_read(conn, target, read, limit),
            None => match FetchResponseBodySource::capture(conn, &owner, &params.request_id) {
                Ok(Some(body)) => PreparedFetchBodyRead::ResponseBody { body, limit },
                Ok(None) => {
                    return FetchCommandTaskStep::Complete(pending_request_action_output_plan(
                        conn,
                        &owner,
                        &params.request_id,
                    ));
                }
                Err(plan) => return FetchCommandTaskStep::Complete(plan),
            },
        };
    FetchCommandTaskStep::Pending(PendingFetchCommandDispatch::new_for_owner(
        cmd.id,
        owner,
        PendingFetchCommandOperation::MaterializeResponseBody(Box::new(prepared)),
    ))
}

fn start_document_body_read(
    conn: &mut CdpConnection,
    target: PageTargetIdentity,
    read: PendingDocumentBodyRead,
    limit: usize,
) -> PreparedFetchBodyRead {
    let (respond, reply) = oneshot::channel();
    let target_id = Some(target.target_id().to_owned());
    let workflow = PreparedCommandWorkflow::new(move |context| async move {
        let completed = read
            .materialize(limit)
            .await
            .map_result_in_worker(|bytes| Ok(response_body_result(bytes)))
            .await;
        context.complete_in_owner_turn(CommandOutputPlan::default(), move |state, _| {
            let (response, navigation) = state.finish_fetch_document_body_read(&target, completed);
            let _ = respond.send(response);
            navigation
        })
    });
    PendingProtocolSchedulerWork::publish_workflow(conn, workflow, target_id);
    PreparedFetchBodyRead::DocumentReply(reply)
}

pub(crate) fn finish_document_body_read(
    conn: &mut CdpConnection,
    target: &PageTargetIdentity,
    completed: CompletedDocumentBodyRead<serde_json::Value>,
) -> (CommandOutputPlan, CommandOutputPlan) {
    let Some(finished) = conn.finish_pending_fetch_response_body_read(target, completed) else {
        return (
            CommandOutputPlan::error(-32000, FetchBodyReadError::RequestNotFound),
            CommandOutputPlan::default(),
        );
    };
    let reply = match finished.result {
        Ok(value) => CommandOutputPlan::result(value),
        Err(error) => CommandOutputPlan::error(-32000, format!("{error:#}")),
    };
    let mut navigation = CommandOutputPlan::default();
    if let Some(mut transfer) = finished.released {
        let (_, source) = transfer.navigation_parts_mut();
        if source
            .reply_session_id()
            .is_some_and(|id| !conn.has_attached_devtools_session(id))
        {
            source.reply_to = None;
        }
        navigation = super::navigation_interception::PausedNavigation::Response(Box::new(transfer))
            .resume(conn)
            .unwrap_or_default();
    }
    (reply, navigation)
}

fn response_body_result(bytes: Vec<u8>) -> serde_json::Value {
    // Chromium returns interception bytes as Base64 even for text responses.
    let (body, base64_encoded) = encode_response_body(bytes);
    json!({ "body": body, "base64Encoded": base64_encoded })
}

fn encode_response_body(bytes: Vec<u8>) -> (String, bool) {
    (BASE64_STANDARD.encode(bytes), true)
}

#[derive(Debug, thiserror::Error)]
enum FetchBodyReadError {
    #[error("RequestNotFound")]
    RequestNotFound,
    #[error("InvalidParams")]
    InvalidParams,
    #[error("Can only get response body on requests captured after headers received.")]
    StreamTaken,
}

pub(super) fn take_response_body_as_stream_command(
    conn: &mut CdpConnection,
    cmd: &Cmd<'_>,
) -> CommandOutputPlan {
    let owner = CommandOwnerScope::capture(conn, cmd.session_id);
    let params: RequestIdParam = match cmd.get_params() {
        Ok(Some(params)) => params,
        _ => {
            return CommandOutputPlan::error(-32602, "InvalidParams");
        }
    };
    if is_redirecting_document_response(conn, &owner, &params.request_id) {
        return redirect_body_error();
    }
    match open_pending_response_navigation_body_stream(conn, cmd.session_id, &params.request_id) {
        Ok(Some(handle)) => {
            return CommandOutputPlan::result(json!({ "stream": handle }));
        }
        Ok(None) => {}
        Err(message) => {
            return CommandOutputPlan::error(-32000, format!("{message:#}"));
        }
    }
    if let Some(pending) = pending_subresource_response_request_for_action_session(
        conn,
        &owner,
        cmd.session_id,
        &params.request_id,
    ) {
        if pending.response_chain.body_taken_as_stream {
            return CommandOutputPlan::error(
                -32000,
                RESPONSE_BODY_NOT_AVAILABLE_AFTER_STREAM_TAKEN,
            );
        }
        match conn.open_io_stream_body_source_for_session_owner(
            cmd.session_id,
            response_body_source(&pending),
        ) {
            Ok(handle) => {
                mark_pending_subresource_response_body_taken_as_stream_for_action_session(
                    conn,
                    &owner,
                    cmd.session_id,
                    &params.request_id,
                );
                return CommandOutputPlan::result(json!({ "stream": handle }));
            }
            Err(message) => {
                return CommandOutputPlan::error(-32000, format!("{message:#}"));
            }
        }
    }
    pending_request_action_output_plan(conn, &owner, &params.request_id)
}

fn is_redirecting_document_response(
    conn: &mut CdpConnection,
    owner: &CommandOwnerScope,
    request_id: &str,
) -> bool {
    conn.pending_document_response_for_owner(owner, owner.session_id(), request_id)
        .filter(|transfer| transfer.is_pending())
        .is_some_and(|transfer| {
            let head = transfer.response_head_for_pause();
            moli_core::network::NavigationInterception::redirect_destination(&head, 0)
                .is_ok_and(|destination| destination.is_some())
        })
}

fn redirect_body_error() -> CommandOutputPlan {
    CommandOutputPlan::error(-32000, "Response body is unavailable for redirects")
}

fn open_pending_response_navigation_body_stream(
    conn: &mut CdpConnection,
    session_id: Option<&str>,
    request_id: &str,
) -> Result<Option<String>> {
    conn.open_pending_fetch_response_body_stream_for_session_owner(session_id, request_id)
}

#[cfg(test)]
mod tests {
    use super::encode_response_body;

    #[test]
    fn encode_response_body_uses_base64_for_text_binary_and_empty_responses() {
        assert_eq!(
            encode_response_body(b"hello".to_vec()),
            ("aGVsbG8=".to_owned(), true)
        );
        assert_eq!(
            encode_response_body(vec![0, 255, b'a']),
            ("AP9h".to_owned(), true)
        );
        assert_eq!(encode_response_body(Vec::new()), (String::new(), true));
    }
}
