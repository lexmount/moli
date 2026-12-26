//! Only lossy diagnostics and the result of an identifiable command can be
//! substituted. Never drop or reorder a notification, owner action or fence.
use super::super::{
    RendererOutputPublication,
    transport_memory::{
        RECORD_FLOOR_BYTES, json_charge,
        runtime_inspector_message_transport_charge_bytes as message_charge,
    },
};
use super::{RendererOutputItem, RendererProtocolObservation};
use crate::runtime::RendererRuntimeInspectorMessage;

const OMITTED: &str = "[truncated by renderer output limit]";
const RESPONSE_ERROR: &str = "Response exceeds renderer output buffer limit";

impl RendererOutputPublication {
    pub(in crate::runtime::protocol_output) fn reduce_for_budget(&mut self, mut excess: usize) {
        // Preserve successful commands whenever trimming diagnostics suffices.
        for replies in [false, true] {
            for record in &mut self.records {
                if excess == 0 {
                    return;
                }
                let before = record.transport_charge_bytes();
                if before <= RECORD_FLOOR_BYTES {
                    continue;
                }
                match &mut record.item {
                    RendererOutputItem::Observation(
                        RendererProtocolObservation::RuntimeInspector(batch),
                    ) => {
                        let mut remaining = excess;
                        for message in &mut batch.messages {
                            let old = message_charge(message);
                            if old <= RECORD_FLOOR_BYTES {
                                continue;
                            }
                            reduce_inspector_message(message, replies);
                            remaining = remaining
                                .saturating_sub(old.saturating_sub(message_charge(message)));
                            if remaining == 0 {
                                break;
                            }
                        }
                    }
                    RendererOutputItem::Observation(
                        RendererProtocolObservation::RuntimeConsole(console),
                    ) if !replies => {
                        console.message = OMITTED.into();
                        console.stack = None;
                        console.args = Vec::new();
                    }
                    RendererOutputItem::Observation(
                        RendererProtocolObservation::RuntimeLifecycleError { text, .. },
                    ) if !replies && text.len() > OMITTED.len() => {
                        *text = OMITTED.into();
                    }
                    #[cfg(feature = "devtools")]
                    RendererOutputItem::NativeTerminal(terminal) if replies => {
                        // State updates and preceding notifications are already
                        // committed to the owner, even if the result cannot fit.
                        if terminal
                            .reply
                            .result
                            .as_ref()
                            .is_ok_and(|value| json_charge(value) > RECORD_FLOOR_BYTES)
                        {
                            terminal.reply.result =
                                Err(super::super::RendererNativeProtocolError {
                                    code: -32000,
                                    message: RESPONSE_ERROR.to_owned(),
                                });
                        }
                    }
                    _ => continue,
                }
                excess =
                    excess.saturating_sub(before.saturating_sub(record.transport_charge_bytes()));
            }
        }
    }
}

fn reduce_inspector_message(message: &mut RendererRuntimeInspectorMessage, replies: bool) {
    let RendererRuntimeInspectorMessage::Protocol(protocol) = message else {
        return;
    };
    if replies {
        if let Some(id) = protocol.renderer_call_id()
            && !protocol.payload().has_field("method")
            && protocol.payload().has_field("result")
        {
            // Keep the renderer call id. Only the protocol projection knows
            // the frontend id and the session that owns this response.
            *message = RendererRuntimeInspectorMessage::protocol(serde_json::json!({
                "id": id.get(),
                "error": { "code": -32000, "message": RESPONSE_ERROR }
            }));
        }
    } else if protocol.payload().method() == Some("Runtime.consoleAPICalled") {
        let marker = serde_json::json!([{"type":"string","value":OMITTED}]);
        if let Some(raw) = protocol.payload().raw_params() {
            // Borrow the members so even a multi-megabyte string in args
            // never needs to be decoded just to discard it.
            type Fields<'a> = std::collections::BTreeMap<String, &'a serde_json::value::RawValue>;
            let Ok(mut fields) = serde_json::from_str::<Fields<'_>>(raw.get()) else {
                return;
            };
            fields.remove("args");
            fields.remove("stackTrace");
            let Ok(mut params) = serde_json::to_value(fields) else {
                return;
            };
            params["args"] = marker;
            let mut trimmed =
                serde_json::json!({"method":"Runtime.consoleAPICalled", "params":params});
            if let Some(session) = protocol.payload().session_id() {
                trimmed["sessionId"] = session.into();
            }
            *message = RendererRuntimeInspectorMessage::protocol(trimmed);
        } else if let Some(params) = protocol
            .value_mut()
            .get_mut("params")
            .and_then(serde_json::Value::as_object_mut)
        {
            params.remove("stackTrace");
            params.insert("args".into(), marker);
        }
    }
}
