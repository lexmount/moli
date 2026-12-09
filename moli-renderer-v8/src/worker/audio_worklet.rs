use crate::{
    context_bootstrap::structured_deserialize_value_for_message_event,
    exception_reporting::v8_message_details, structured_clone::V8StructuredClonePayload,
    types::MessagePortId, util::get_private_value,
};

pub(crate) const CONSTRUCTOR_SLOT: &str = "__moliAudioWorkletConstructor";

#[derive(Debug)]
pub(crate) struct ProcessorConstruction {
    pub(crate) id: MessagePortId,
    pub(crate) name: Vec<u16>,
    pub(crate) options: V8StructuredClonePayload,
    pub(crate) time: f64,
    pub(crate) frame: f64,
}

#[derive(Debug)]
pub(crate) struct ConstructionError {
    pub(crate) message: String,
    pub(crate) filename: String,
    pub(crate) lineno: u32,
    pub(crate) colno: u32,
}

pub(super) fn construct(scope: &mut v8::PinScope<'_, '_>, request: ProcessorConstruction) {
    let Some(state) = super::get_worker_state(scope) else {
        return;
    };
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let scope = &mut try_catch.init();
    let decoded = structured_deserialize_value_for_message_event(scope, &request.options);
    let constructed = if let Ok(Some((options, ports))) = decoded {
        invoke_constructor(scope, &request, options, ports).is_some()
    } else {
        state
            .borrow()
            .message_port_registry
            .discard_message(request.options);
        false
    };
    if scope.has_terminated() {
        return;
    }
    let error = (!constructed).then(|| {
        let (message, filename, lineno, colno) = scope
            .message()
            .map(|message| v8_message_details(scope, message))
            .unwrap_or_else(|| {
                (
                    "AudioWorklet processor construction failed.".to_owned(),
                    String::new(),
                    0,
                    0,
                )
            });
        ConstructionError {
            message,
            filename,
            lineno,
            colno,
        }
    });
    state
        .borrow()
        .send_audio_worklet_construction_result(request.id, error);
}

fn invoke_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    request: &ProcessorConstruction,
    options: v8::Local<'s, v8::Value>,
    ports: v8::Local<'s, v8::Array>,
) -> Option<()> {
    let global = scope.get_current_context().global(scope);
    let constructor =
        v8::Local::<v8::Function>::try_from(get_private_value(scope, global, CONSTRUCTOR_SLOT)?)
            .ok()?;
    let name = v8::String::new_from_two_byte(scope, &request.name, v8::NewStringType::Normal)?;
    let port = ports.get_index(scope, 0)?;
    let time = v8::Number::new(scope, request.time);
    let frame = v8::Number::new(scope, request.frame);
    crate::script_execution::call_function(
        scope,
        constructor,
        global.into(),
        &[name.into(), options, port, time.into(), frame.into()],
    )?;
    Some(())
}
