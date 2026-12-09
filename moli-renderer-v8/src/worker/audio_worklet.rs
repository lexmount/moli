use crate::{
    context_bootstrap::structured_deserialize_value_for_message_event,
    exception_reporting::v8_message_details, structured_clone::V8StructuredClonePayload,
    types::MessagePortId, util::get_private_value,
};
use moli_audio::dsp::{WorkletClock, WorkletOutput, WorkletQuantum};
use moli_fetch::RequestCredentialsMode;
use moli_webapi::web_audio::buffer::sample_view;
use std::sync::{Arc, mpsc::Sender};
use url::Url;

pub(crate) const CONSTRUCTOR_SLOT: &str = "__moliAudioWorkletConstructor";
pub(crate) const PROCESS_SLOT: &str = "__moliAudioWorkletProcess";

#[derive(Debug)]
pub(crate) struct ModuleSettings {
    pub(crate) credentials: RequestCredentialsMode,
    pub(crate) policy: crate::blob::ObjectUrlPolicySnapshot,
    pub(crate) referrer_url: Option<Url>,
}

#[derive(Debug)]
pub(crate) struct ModuleLoad {
    pub(crate) url: Url,
    pub(crate) settings: Arc<ModuleSettings>,
    pub(crate) initial_port: Option<V8StructuredClonePayload>,
}

#[derive(Debug)]
pub(crate) struct ProcessorConstruction {
    pub(crate) id: MessagePortId,
    pub(crate) name: Vec<u16>,
    pub(crate) options: V8StructuredClonePayload,
    pub(crate) time: f64,
    pub(crate) frame: f64,
}

#[derive(Debug)]
pub(crate) struct ProcessorError {
    pub(crate) message: String,
    pub(crate) filename: String,
    pub(crate) lineno: u32,
    pub(crate) colno: u32,
}

#[derive(Debug)]
pub(crate) enum RenderTask {
    Process {
        id: MessagePortId,
        quantum: WorkletQuantum,
        reply: Sender<Result<Option<WorkletOutput>, ProcessorError>>,
    },
    Checkpoint {
        clock: WorkletClock,
        reply: Sender<()>,
    },
}

fn processor_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    message: Option<v8::Local<'s, v8::Message>>,
    fallback: &str,
) -> ProcessorError {
    let (message, filename, lineno, colno) = message
        .map(|message| v8_message_details(scope, message))
        .unwrap_or_else(|| (fallback.to_owned(), String::new(), 0, 0));
    ProcessorError {
        message,
        filename,
        lineno,
        colno,
    }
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
        let message = scope.message();
        processor_error(
            scope,
            message,
            "AudioWorklet processor construction failed.",
        )
    });
    state
        .borrow()
        .send_audio_worklet_construction_result(request.id, error);
}

pub(super) fn load_module(scope: &mut v8::PinScope<'_, '_>, request: ModuleLoad) {
    let Some(state) = super::get_worker_state(scope) else {
        return;
    };
    if let Some(payload) = request.initial_port
        && !install_shared_port(scope, &payload)
    {
        state
            .borrow()
            .message_port_registry
            .discard_message(payload);
        state.borrow().send_audio_worklet_module_result(
            request.url,
            Some("Failed to initialize the AudioWorklet port.".to_owned()),
        );
        return;
    }
    super::module_runtime::queue_audio_worklet_module(scope, request.url, request.settings);
}

fn install_shared_port(
    scope: &mut v8::PinScope<'_, '_>,
    payload: &V8StructuredClonePayload,
) -> bool {
    let Ok(Some((_, ports))) = structured_deserialize_value_for_message_event(scope, payload)
    else {
        return false;
    };
    let Some(port) = ports.get_index(scope, 0) else {
        return false;
    };
    let global = scope.get_current_context().global(scope);
    global.define_own_property(
        scope,
        crate::util::v8str(scope, "port").into(),
        port,
        v8::PropertyAttribute::READ_ONLY,
    ) == Some(true)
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
    let id = v8::BigInt::new_from_u64(scope, request.id);
    crate::script_execution::call_function(
        scope,
        constructor,
        global.into(),
        &[
            id.into(),
            name.into(),
            options,
            port,
            time.into(),
            frame.into(),
        ],
    )
    .ok()?;
    Some(())
}

pub(super) fn process(
    scope: &mut v8::PinScope<'_, '_>,
    id: MessagePortId,
    quantum: WorkletQuantum,
) -> Result<Option<WorkletOutput>, ProcessorError> {
    let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
    let scope = &mut try_catch.init();
    if let Some(output) = invoke_process(scope, id, quantum) {
        return Ok(output);
    }
    if scope.has_terminated() {
        return Ok(None);
    }
    let message = scope.message();
    Err(processor_error(
        scope,
        message,
        "AudioWorklet processor rendering failed.",
    ))
}

fn invoke_process<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: MessagePortId,
    quantum: WorkletQuantum,
) -> Option<Option<WorkletOutput>> {
    let inputs = quantum
        .inputs
        .into_iter()
        .map(|port| {
            let channels = port
                .into_iter()
                .map(|samples| sample_view(scope, samples).into())
                .collect::<Vec<_>>();
            frozen_array(scope, &channels).map(Into::into)
        })
        .collect::<Option<Vec<_>>>()?;
    let inputs = frozen_array(scope, &inputs)?;
    let mut output_views = Vec::new();
    let mut outputs = Vec::with_capacity(quantum.output_channels.len());
    for count in quantum.output_channels {
        let channels = (0..count)
            .map(|_| {
                let view = sample_view(scope, vec![0.0; quantum.frames]);
                output_views.push(view);
                view.into()
            })
            .collect::<Vec<_>>();
        outputs.push(frozen_array(scope, &channels)?.into());
    }
    let outputs = frozen_array(scope, &outputs)?;
    let parameters = v8::Object::new(scope);
    for (name, samples) in quantum.parameters {
        let name = v8::String::new_from_two_byte(scope, &name, v8::NewStringType::Normal)?;
        let samples = sample_view(scope, samples);
        parameters
            .create_data_property(scope, name.into(), samples.into())
            .filter(|&ok| ok)?;
    }
    let id = v8::BigInt::new_from_u64(scope, id);
    let result = call_process(
        scope,
        quantum.clock,
        id.into(),
        &[inputs.into(), outputs.into(), parameters.into()],
    )?;
    if result.is_null() {
        return Some(None);
    }
    let mut bytes = vec![0; quantum.frames * size_of::<f32>()];
    let channels = output_views
        .into_iter()
        .map(|view| {
            if view.copy_contents(&mut bytes) != bytes.len() {
                return vec![0.0; quantum.frames];
            }
            bytes
                .as_chunks::<{ size_of::<f32>() }>()
                .0
                .iter()
                .copied()
                .map(f32::from_ne_bytes)
                .collect()
        })
        .collect();
    Some(Some(WorkletOutput {
        active_source: result.is_true(),
        channels,
    }))
}

pub(super) fn advance_clock(scope: &mut v8::PinScope<'_, '_>, clock: WorkletClock) {
    let id = v8::undefined(scope);
    let _ = call_process(scope, clock, id.into(), &[]);
}

fn call_process<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    clock: WorkletClock,
    id: v8::Local<'s, v8::Value>,
    arguments: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let callback =
        v8::Local::<v8::Function>::try_from(get_private_value(scope, global, PROCESS_SLOT)?)
            .ok()?;
    let time = v8::Number::new(scope, clock.frame as f64 / clock.sample_rate);
    let frame = v8::Number::new(scope, clock.frame as f64);
    let mut args = Vec::from([id, time.into(), frame.into()]);
    args.extend_from_slice(arguments);
    crate::script_execution::call_function(scope, callback, global.into(), &args).ok()
}

fn frozen_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    elements: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Array>> {
    let array = v8::Array::new_with_elements(scope, elements);
    array
        .set_integrity_level(scope, v8::IntegrityLevel::Frozen)
        .filter(|&ok| ok)?;
    Some(array)
}
