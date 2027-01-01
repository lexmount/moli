use moli_inspector_json::InspectorJson;
use std::time::Instant;

use axum::extract::ws::Message;
use futures_util::{Sink, SinkExt};
use moli_bounded_json::{BoundedJsonError, json_string_between_with_limit, to_string_with_limit};
use serde_json::{Number, Value};
use tokio::sync::{mpsc, oneshot};

use self::pending_bytes::{PendingByteBudget, PendingByteReservation};

mod pending_bytes;
#[cfg(test)]
mod tests;

// Keep the outbound boundary bounded. A slow frontend is detached instead of
// growing protocol output without limit or blocking the target owner.
const DEFAULT_WRITER_QUEUE_CAPACITY: usize = 1024;
const DEFAULT_MAX_PENDING_WRITER_BYTES: usize = 64 * 1024 * 1024;
const DEFAULT_MAX_WRITER_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct CdpSocketSink {
    output_tx: mpsc::Sender<SocketWriterCommand>,
    close_tx: tokio::sync::watch::Sender<bool>,
    pending_byte_budget: PendingByteBudget,
    max_message_bytes: usize,
}

struct ProtocolOutputEnvelope {
    message: String,
    _pending_bytes: PendingByteReservation,
}

enum SocketWriterCommand {
    Output(ProtocolOutputEnvelope),
    Flush(oneshot::Sender<bool>),
    CloseAfterFlush,
}

pub(crate) fn spawn_socket_sink<S: Sink<Message> + Unpin + Send + 'static>(
    socket: S,
) -> (CdpSocketSink, oneshot::Receiver<S>) {
    spawn_socket_sink_with_limits(
        socket,
        DEFAULT_WRITER_QUEUE_CAPACITY,
        DEFAULT_MAX_PENDING_WRITER_BYTES,
        DEFAULT_MAX_WRITER_MESSAGE_BYTES,
    )
}

fn spawn_socket_sink_with_limits<S: Sink<Message> + Unpin + Send + 'static>(
    socket: S,
    queue_capacity: usize,
    max_pending_bytes: usize,
    max_message_bytes: usize,
) -> (CdpSocketSink, oneshot::Receiver<S>) {
    let (output_tx, mut output_rx) = mpsc::channel::<SocketWriterCommand>(queue_capacity);
    let (close_tx, mut close_rx) = tokio::sync::watch::channel(false);
    let (finished_tx, finished_rx) = oneshot::channel();
    let pending_byte_budget = PendingByteBudget::new(max_pending_bytes);
    tokio::spawn(async move {
        let mut socket = socket;
        loop {
            let command = tokio::select! {
                biased;
                _ = close_rx.changed() => break,
                command = output_rx.recv() => {
                    let Some(command) = command else {
                        break;
                    };
                    command
                }
            };
            let envelope = match command {
                SocketWriterCommand::Output(envelope) => envelope,
                SocketWriterCommand::CloseAfterFlush => break,
                SocketWriterCommand::Flush(completed) => {
                    let flushed = tokio::select! {
                        biased;
                        _ = close_rx.changed() => false,
                        result = socket.flush() => result.is_ok(),
                    };
                    let _ = completed.send(flushed);
                    if !flushed {
                        break;
                    }
                    continue;
                }
            };
            let ProtocolOutputEnvelope {
                message,
                _pending_bytes,
            } = envelope;
            let trace_started = moli_trace::cdp_runtime_trace_enabled().then(Instant::now);
            if trace_started.is_some() {
                tracing::info!(
                    target: "moli_cdp_runtime",
                    stage = "writer_batch_start",
                    messages = 1,
                );
            }
            let sent = tokio::select! {
                biased;
                _ = close_rx.changed() => false,
                sent = send_socket_text(&mut socket, message) => sent,
            };
            if !sent {
                break;
            }
            if let Some(started) = trace_started {
                tracing::info!(
                    target: "moli_cdp_runtime",
                    stage = "writer_batch_done",
                    messages = 1,
                    elapsed_us = %started.elapsed().as_micros(),
                );
            }
        }
        let _ = finished_tx.send(socket);
    });
    (
        CdpSocketSink {
            output_tx,
            close_tx,
            pending_byte_budget,
            max_message_bytes,
        },
        finished_rx,
    )
}

impl CdpSocketSink {
    /// Confirms that every preceding output was flushed by the sole writer.
    /// Callers must bound their wait.
    pub(crate) async fn flush(&self) -> bool {
        let (completed, receiver) = oneshot::channel();
        if self
            .output_tx
            .send(SocketWriterCommand::Flush(completed))
            .await
            .is_err()
        {
            return false;
        }
        receiver.await.unwrap_or(false)
    }

    fn reserve_output(&self, message: String) -> Result<ProtocolOutputEnvelope, BoundedJsonError> {
        let reservation = self
            .pending_byte_budget
            .try_reserve(message.len())
            .ok_or_else(|| BoundedJsonError::LimitExceeded {
                limit: self.pending_byte_budget.available(),
            })?;
        Ok(ProtocolOutputEnvelope {
            message,
            _pending_bytes: reservation,
        })
    }

    fn prepare_output(
        &self,
        mut message: InspectorJson,
    ) -> Result<ProtocolOutputEnvelope, BoundedJsonError> {
        let limit = || {
            self.max_message_bytes
                .min(self.pending_byte_budget.available())
        };
        if !matches!(
            message.method(),
            Some(
                "Network.requestWillBeSent"
                    | "Fetch.requestPaused"
                    | "Fetch.authRequired"
                    | "Target.receivedMessageFromTarget"
            )
        ) {
            return self.reserve_output(serialize_owned_message_with_limit(message, limit())?);
        }
        // Budget admission can also fail after serialization if another producer
        // claimed the available bytes. Each retry removes one optional field.
        loop {
            let result = to_string_with_limit(&message, limit())
                .and_then(|encoded| self.reserve_output(encoded));
            if !matches!(result, Err(BoundedJsonError::LimitExceeded { .. }))
                || !omit_upload_field(message.value_mut())
            {
                return result;
            }
        }
    }

    pub(crate) fn enqueue_owned_message(&self, message: impl Into<InspectorJson>) -> bool {
        let envelope = match self.prepare_output(message.into()) {
            Ok(envelope) => envelope,
            Err(BoundedJsonError::LimitExceeded { .. }) => {
                tracing::warn!(
                    max_message_bytes = self.max_message_bytes,
                    available_pending_bytes = self.pending_byte_budget.available(),
                    max_pending_bytes = self.pending_byte_budget.limit(),
                    "closing CDP frontend after oversized protocol message"
                );
                self.close();
                return false;
            }
            Err(BoundedJsonError::Serialization(error)) => {
                tracing::warn!(?error, "failed to serialize CDP protocol output");
                self.close();
                return false;
            }
        };
        if self
            .output_tx
            .try_send(SocketWriterCommand::Output(envelope))
            .is_err()
        {
            self.close();
            return false;
        }
        true
    }

    pub(crate) fn close(&self) {
        self.close_tx.send_replace(true);
    }

    pub(crate) fn close_after_flush(&self) {
        if self
            .output_tx
            .try_send(SocketWriterCommand::CloseAfterFlush)
            .is_err()
        {
            self.close();
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        let (output_tx, _output_rx) = mpsc::channel(1);
        let (close_tx, _close_rx) = tokio::sync::watch::channel(false);
        Self {
            output_tx,
            close_tx,
            pending_byte_budget: PendingByteBudget::new(DEFAULT_MAX_PENDING_WRITER_BYTES),
            max_message_bytes: DEFAULT_MAX_WRITER_MESSAGE_BYTES,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_stalled_writer_for_test(
        queue_capacity: usize,
    ) -> (Self, StalledCdpSocketWriter) {
        let (output_tx, output_rx) = mpsc::channel(queue_capacity);
        let (close_tx, close_rx) = tokio::sync::watch::channel(false);
        (
            Self {
                output_tx,
                close_tx,
                pending_byte_budget: PendingByteBudget::new(DEFAULT_MAX_PENDING_WRITER_BYTES),
                max_message_bytes: DEFAULT_MAX_WRITER_MESSAGE_BYTES,
            },
            StalledCdpSocketWriter {
                output_rx,
                close_rx,
            },
        )
    }
}

// Prefer original bytes to the redundant, potentially lossy and heavily escaped
// text. Never truncate either representation or change the upload itself.
fn omit_upload_field(message: &mut Value) -> bool {
    match message.get("method").and_then(Value::as_str) {
        Some("Network.requestWillBeSent" | "Fetch.requestPaused" | "Fetch.authRequired") => {
            let Some(request) = message
                .pointer_mut("/params/request")
                .and_then(Value::as_object_mut)
            else {
                return false;
            };
            request.remove("postData").is_some() || request.remove("postDataEntries").is_some()
        }
        Some("Target.receivedMessageFromTarget") => {
            // Non-flat sessions carry the original notification as a JSON string.
            // Decode it only on overflow. Leave unrelated Inspector payloads intact.
            let Some(Value::String(inner)) = message.pointer_mut("/params/message") else {
                return false;
            };
            let Ok(mut event) = serde_json::from_str(inner) else {
                return false;
            };
            if !omit_upload_field(&mut event) {
                return false;
            }
            *inner = event.to_string();
            true
        }
        _ => false,
    }
}

struct OwnedOuterHtmlResponse {
    id: Number,
    outer_html: String,
    session_id: Option<String>,
}

fn serialize_owned_message_with_limit(
    message: impl Into<InspectorJson>,
    limit: usize,
) -> Result<String, BoundedJsonError> {
    let message = match message.into().into_parsed() {
        Ok(value) => value,
        Err(raw) => return to_string_with_limit(&raw, limit),
    };
    let response = match take_owned_outer_html_response(message) {
        Ok(response) => response,
        Err(message) => return to_string_with_limit(&message, limit),
    };

    let prefix = format!("{{\"id\":{},\"result\":{{\"outerHTML\":\"", response.id);
    let suffix = if let Some(session_id) = response.session_id {
        let encoded_session_id = to_string_with_limit(&session_id, limit)?;
        let mut suffix = String::with_capacity(encoded_session_id.len() + 15);
        suffix.push_str("\"},\"sessionId\":");
        suffix.push_str(&encoded_session_id);
        suffix.push('}');
        suffix
    } else {
        "\"}}".to_owned()
    };
    json_string_between_with_limit(response.outer_html, &prefix, &suffix, limit)
}

fn take_owned_outer_html_response(message: Value) -> Result<OwnedOuterHtmlResponse, Value> {
    let Value::Object(object) = &message else {
        return Err(message);
    };
    let Some(id) = object
        .get("id")
        .and_then(Value::as_number)
        .filter(|id| id.is_i64() || id.is_u64())
        .cloned()
    else {
        return Err(message);
    };
    let session_id = match object.get("sessionId") {
        Some(Value::String(session_id)) => Some(session_id),
        Some(_) => return Err(message),
        None => None,
    };
    if object.len() != 2 + usize::from(session_id.is_some()) {
        return Err(message);
    }
    let Some(result) = object.get("result").and_then(Value::as_object) else {
        return Err(message);
    };
    if result.len() != 1 || !matches!(result.get("outerHTML"), Some(Value::String(_))) {
        return Err(message);
    }

    let Value::Object(mut object) = message else {
        unreachable!("the message shape was validated above");
    };
    let session_id = object.remove("sessionId").map(|value| {
        let Value::String(session_id) = value else {
            unreachable!("the session id shape was validated above");
        };
        session_id
    });
    let Value::Object(mut result) = object
        .remove("result")
        .expect("the result field was validated above")
    else {
        unreachable!("the result shape was validated above");
    };
    let Value::String(outer_html) = result
        .remove("outerHTML")
        .expect("the outerHTML field was validated above")
    else {
        unreachable!("the outerHTML shape was validated above");
    };
    Ok(OwnedOuterHtmlResponse {
        id,
        outer_html,
        session_id,
    })
}

#[cfg(test)]
pub(crate) struct StalledCdpSocketWriter {
    output_rx: mpsc::Receiver<SocketWriterCommand>,
    close_rx: tokio::sync::watch::Receiver<bool>,
}

#[cfg(test)]
impl StalledCdpSocketWriter {
    pub(crate) fn is_empty(&self) -> bool {
        self.output_rx.is_empty()
    }

    pub(crate) fn take_message(&mut self) -> serde_json::Value {
        serde_json::from_str(&self.take_text()).expect("queued CDP output JSON")
    }

    pub(crate) fn take_text(&mut self) -> String {
        let command = self
            .output_rx
            .try_recv()
            .expect("stalled CDP writer should have queued output");
        let SocketWriterCommand::Output(envelope) = command else {
            panic!("stalled CDP writer received close before output");
        };
        envelope.message
    }

    pub(crate) fn is_open(&self) -> bool {
        !*self.close_rx.borrow()
    }
}

async fn send_socket_text<S: Sink<Message> + Unpin>(socket: &mut S, text: String) -> bool {
    socket.send(Message::Text(text.into())).await.is_ok()
}
