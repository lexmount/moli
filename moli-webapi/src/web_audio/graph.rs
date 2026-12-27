//! Audio connections, source schedules, and snapshots for DSP rendering.

use super::*;
use moli_webapi_declare::WebApiInstance;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[cfg(feature = "audio-ext")]
pub mod realtime;

const CONTEXT: &str = "__moliAudioNodeContext";
const ANALYSERS: &str = "__moliAudioContextActiveAnalysers";
const SCRIPT_PROCESSORS: &str = "__moliAudioContextScriptProcessors";
const SCHEDULED_SOURCES: &str = "__moliAudioScheduledSources";
const REALTIME_GRAPH_CLOSED: &str = "__moliRealtimeAudioGraphClosed";
const DESTINATION: &str = "__moliAudioContextDestination";
const INPUTS: &str = "__moliAudioNodeInputs";
const OUTPUTS: &str = "__moliAudioNodeOutputs";
const EDGE_SOURCE: &str = "__moliAudioConnectionSource";
const EDGE_DESTINATION: &str = "__moliAudioConnectionDestination";
const EDGE_OUTPUT: &str = "__moliAudioConnectionOutput";
const EDGE_INPUT: &str = "__moliAudioConnectionInput";
const START_TIME: &str = "__moliAudioSourceStartTime";
const STOP_TIME: &str = "__moliAudioSourceStopTime";
const WORKLETS: &str = "__moliAudioContextWorklets";
const WORKLET_ID: &str = "__moliAudioWorkletProcessorId";
const WORKLET_OUTPUT_CHANNELS: &str = "__moliAudioWorkletOutputChannels";
const WORKLET_RENDER_STATE: &str = "__moliAudioWorkletRenderState";

pub fn register_worklet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    node: v8::Local<'s, v8::Object>,
    id: u64,
    output_channels: Option<&[u32]>,
) {
    let id = v8::BigInt::new_from_u64(scope, id);
    set_private_value(scope, node, WORKLET_ID, id.into());
    if let Some(channels) = output_channels {
        let channels = channels
            .iter()
            .map(|&count| v8::Integer::new_from_unsigned(scope, count).into())
            .collect::<Vec<_>>();
        let channels = v8::Array::new_with_elements(scope, &channels);
        set_private_value(scope, node, WORKLET_OUTPUT_CHANNELS, channels.into());
    }
    add_edge(scope, context, WORKLETS, node);
    notify_realtime_edit(scope, context);
}

pub fn worklet_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    let id = v8::Local::<v8::BigInt>::try_from(get_private_value(scope, node, WORKLET_ID)?).ok()?;
    Some(id.u64_value().0)
}

fn worklet_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> dsp::WorkletState {
    let Some(state) = get_private_value(scope, node, WORKLET_RENDER_STATE) else {
        return dsp::WorkletState::ActiveSource;
    };
    if state.strict_equals(v8str(scope, "failed").into()) {
        dsp::WorkletState::Failed
    } else {
        dsp::WorkletState::InactiveSource
    }
}

pub fn clear_worklets<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Object>) {
    set_private_value(scope, context, WORKLETS, v8::undefined(scope).into());
}

pub fn has_registered_worklets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> bool {
    web_audio_array_slot(scope, context, WORKLETS).is_some_and(|nodes| nodes.length() != 0)
}

pub fn initialize_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Object>,
) {
    set_context(scope, node, context);
    node::initialize(scope, node);
    initialize_connections(scope, node);
}

pub(super) fn initialize_destination<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Object>,
    channels: u32,
) {
    set_context(scope, node, context);
    // The destination factory already knows the layout, including the
    // validated channel count of an offline context.
    node::initialize_metadata(scope, node, 1, channels, "explicit");
    initialize_connections(scope, node);
    set_destination(scope, context, node);
}

fn initialize_connections<'s>(scope: &mut v8::PinScope<'s, '_>, node: v8::Local<'s, v8::Object>) {
    for slot in [INPUTS, OUTPUTS] {
        let array = v8::Array::new(scope, 0);
        set_private_value(scope, node, slot, array.into());
    }
}

pub(super) fn set_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    endpoint: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Object>,
) {
    set_private_value(scope, endpoint, CONTEXT, context.into());
}

pub fn initialize_source<'s>(scope: &mut v8::PinScope<'s, '_>, node: v8::Local<'s, v8::Object>) {
    set_web_audio_number_slot(scope, node, START_TIME, f64::INFINITY);
    set_web_audio_number_slot(scope, node, STOP_TIME, f64::INFINITY);
}

pub fn set_destination<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    node: v8::Local<'s, v8::Object>,
) {
    set_private_value(scope, context, DESTINATION, node.into());
}

pub fn node_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let context = web_audio_object_slot(scope, node, CONTEXT);
    if context.is_none() {
        throw_type_error(scope, "Illegal invocation: expected an AudioNode.");
    }
    context
}

fn objects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Vec<v8::Local<'s, v8::Object>> {
    let Some(array) = web_audio_array_slot(scope, owner, slot) else {
        return Vec::new();
    };
    (0..array.length())
        .filter_map(|index| {
            array
                .get_index(scope, index)
                .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        })
        .collect()
}

fn add_edge<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    slot: &'static str,
    other: v8::Local<'s, v8::Object>,
) {
    if objects(scope, node, slot).contains(&other) {
        return;
    }
    append_object(scope, node, slot, other);
}

fn append_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    slot: &'static str,
    other: v8::Local<'s, v8::Object>,
) {
    let array = web_audio_array_slot(scope, node, slot).unwrap_or_else(|| {
        let array = v8::Array::new(scope, 0);
        set_private_value(scope, node, slot, array.into());
        array
    });
    let index = v8::Integer::new_from_unsigned(scope, array.length())
        .to_string(scope)
        .expect("native array index should stringify");
    let _ = array.create_data_property(scope, index.into(), other.into());
}

fn remove_edge<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    slot: &'static str,
    other: v8::Local<'s, v8::Object>,
) {
    let values: Vec<v8::Local<v8::Value>> = objects(scope, node, slot)
        .into_iter()
        .filter(|value| *value != other)
        .map(Into::into)
        .collect();
    let array = v8::Array::new_with_elements(scope, &values);
    set_private_value(scope, node, slot, array.into());
}

// Both endpoints retain the same GC-managed record. Port identity is necessary
// for duplicate connections and for disconnecting only one of several routes.
struct Connection<'s> {
    record: v8::Local<'s, v8::Object>,
    source: v8::Local<'s, v8::Object>,
    destination: v8::Local<'s, v8::Object>,
    output: u32,
    input: u32,
}

fn connections<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Vec<Connection<'s>> {
    objects(scope, node, slot)
        .into_iter()
        .filter_map(|record| {
            Some(Connection {
                record,
                source: web_audio_object_slot(scope, record, EDGE_SOURCE)?,
                destination: web_audio_object_slot(scope, record, EDGE_DESTINATION)?,
                output: web_audio_number_slot(scope, record, EDGE_OUTPUT)? as u32,
                input: web_audio_number_slot(scope, record, EDGE_INPUT)? as u32,
            })
        })
        .collect()
}

fn port_in_range(scope: &mut v8::PinScope<'_, '_>, port: u32, count: u32) -> bool {
    if port >= count {
        throw_dom_exception(
            scope,
            "IndexSizeError",
            1,
            "Audio node port index is out of range.",
        );
        return false;
    }
    true
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioNode.connect")]
struct ConnectArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::AudioNode)]
    destination: v8::Local<'s, v8::Object>,
    #[webidl(default = 0)]
    output: u32,
    #[webidl(default = 0)]
    input: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioNode.connect")]
struct ConnectParamArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::AudioParam)]
    destination: v8::Local<'s, v8::Object>,
    #[webidl(default = 0)]
    output: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioNode.disconnect")]
struct DisconnectNodeArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::AudioNode)]
    destination: v8::Local<'s, v8::Object>,
    #[webidl(default = 0)]
    output: u32,
    #[webidl(default = 0)]
    input: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioNode.disconnect")]
struct DisconnectParamArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::AudioParam)]
    destination: v8::Local<'s, v8::Object>,
    #[webidl(default = 0)]
    output: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioNode.disconnect")]
struct DisconnectOutputArgs {
    #[webidl(required)]
    output: u32,
}

fn selects_param_overload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> bool {
    args.length() <= 2
        && v8::Local::<v8::Object>::try_from(args.get(0))
            .is_ok_and(|object| web_api_interfaces::AudioParam::is_instance(scope, object))
}

pub fn connect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    let parameter = selects_param_overload(scope, args);
    let (destination, output, input) = if parameter {
        let parsed = webidl::parse_args::<ConnectParamArgs>(scope, args)?;
        (parsed.destination, parsed.output, 0)
    } else {
        let parsed = webidl::parse_args::<ConnectArgs>(scope, args)?;
        (parsed.destination, parsed.output, parsed.input)
    };
    let context = node_context(scope, source)?;
    let target_context = node_context(scope, destination)?;
    let output_count = node::output_count(scope, source);
    let input_count = if parameter {
        1
    } else {
        node::input_count(scope, destination)
    };
    if !port_in_range(scope, output, output_count) || !port_in_range(scope, input, input_count) {
        return None;
    }
    if context != target_context {
        throw_dom_exception(
            scope,
            "InvalidAccessError",
            15,
            "Audio nodes must belong to the same context.",
        );
        return None;
    }
    if connections(scope, source, OUTPUTS)
        .iter()
        .any(|connection| {
            connection.destination == destination
                && connection.output == output
                && connection.input == input
        })
    {
        return (!parameter).then_some(destination);
    }
    let record = v8::Object::new(scope);
    set_private_value(scope, record, EDGE_SOURCE, source.into());
    set_private_value(scope, record, EDGE_DESTINATION, destination.into());
    set_web_audio_number_slot(scope, record, EDGE_OUTPUT, f64::from(output));
    set_web_audio_number_slot(scope, record, EDGE_INPUT, f64::from(input));
    add_edge(scope, source, OUTPUTS, record);
    // Realtime rendering follows outputs from the active sources. Keeping
    // reverse edges here would root every finished one-shot at the destination.
    #[cfg(feature = "audio-ext")]
    if realtime::routing_changed(scope, context) {
        return Some(destination);
    }
    add_edge(scope, destination, INPUTS, record);
    if get_private_value(scope, destination, analyser::FFT_SIZE).is_some() {
        // Track candidates for automatic pull: analysers with input
        // can process even without an output connection.
        add_edge(scope, context, ANALYSERS, destination);
    }
    update_script_processor_connections(scope, context, source);
    update_script_processor_connections(scope, context, destination);
    notify_realtime_edit(scope, context);
    (!parameter).then_some(destination)
}

pub fn disconnect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    // Finish all Web IDL conversions before reading graph state or removing edges.
    let Some(selection) = DisconnectSelection::parse(scope, args) else {
        return;
    };
    let Some(context) = node_context(scope, source) else {
        return;
    };
    if let Some(output) = selection.output {
        let count = node::output_count(scope, source);
        if !port_in_range(scope, output, count) {
            return;
        }
    }
    if let (Some(destination), Some(input)) = (selection.destination, selection.input) {
        let count = node::input_count(scope, destination);
        if !port_in_range(scope, input, count) {
            return;
        }
    }
    let selected: Vec<_> = connections(scope, source, OUTPUTS)
        .into_iter()
        .filter(|connection| selection.matches(connection))
        .collect();
    if selection.destination.is_some() && selected.is_empty() {
        throw_dom_exception(
            scope,
            "InvalidAccessError",
            15,
            "The selected audio ports are not connected.",
        );
        return;
    }
    let changed = !selected.is_empty();
    for connection in selected {
        remove_edge(scope, source, OUTPUTS, connection.record);
        remove_edge(scope, connection.destination, INPUTS, connection.record);
        if get_private_value(scope, connection.destination, analyser::FFT_SIZE).is_some()
            && objects(scope, connection.destination, INPUTS).is_empty()
        {
            remove_edge(scope, context, ANALYSERS, connection.destination);
        }
        update_script_processor_connections(scope, context, connection.destination);
    }
    #[cfg(feature = "audio-ext")]
    realtime::routing_changed(scope, context);
    if changed {
        update_script_processor_connections(scope, context, source);
        notify_realtime_edit(scope, context);
    }
}

fn update_script_processor_connections<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    node: v8::Local<'s, v8::Object>,
) {
    if node::script_processor_buffer_size(scope, node).is_none() {
        return;
    }
    if [INPUTS, OUTPUTS].into_iter().any(|slot| {
        web_audio_array_slot(scope, node, slot).is_some_and(|edges| edges.length() != 0)
    }) {
        add_edge(scope, context, SCRIPT_PROCESSORS, node);
    } else {
        remove_edge(scope, context, SCRIPT_PROCESSORS, node);
    }
}

#[derive(Default)]
struct DisconnectSelection<'s> {
    destination: Option<v8::Local<'s, v8::Object>>,
    output: Option<u32>,
    input: Option<u32>,
}

impl<'s> DisconnectSelection<'s> {
    fn parse(
        scope: &mut v8::PinScope<'s, '_>,
        args: &v8::FunctionCallbackArguments<'s>,
    ) -> Option<Self> {
        if args.length() == 0 {
            return Some(Self::default());
        }
        if selects_param_overload(scope, args) {
            let parsed = webidl::parse_args::<DisconnectParamArgs>(scope, args)?;
            return Some(Self {
                destination: Some(parsed.destination),
                output: (args.length() >= 2).then_some(parsed.output),
                input: None,
            });
        }
        let value = args.get(0);
        // The single-argument overload accepts a number, including objects
        // convertible to a number. Author Proxies do not acquire native brands.
        let interface = v8::Local::<v8::Object>::try_from(value)
            .is_ok_and(|object| web_api_interfaces::AudioNode::is_instance(scope, object));
        if args.length() == 1 && !interface {
            let parsed = webidl::parse_args::<DisconnectOutputArgs>(scope, args)?;
            return Some(Self {
                output: Some(parsed.output),
                ..Self::default()
            });
        }
        let parsed = webidl::parse_args::<DisconnectNodeArgs>(scope, args)?;
        node_context(scope, parsed.destination)?;
        Some(Self {
            destination: Some(parsed.destination),
            output: (args.length() >= 2).then_some(parsed.output),
            input: (args.length() >= 3).then_some(parsed.input),
        })
    }

    fn matches(&self, connection: &Connection<'s>) -> bool {
        self.destination
            .is_none_or(|destination| destination == connection.destination)
            && self.output.is_none_or(|output| output == connection.output)
            && self.input.is_none_or(|input| input == connection.input)
    }
}

pub fn source_started<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> bool {
    web_audio_number_slot(scope, node, START_TIME).is_some_and(f64::is_finite)
}

pub fn start_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    when: f64,
    extra_times: &[f64],
) -> bool {
    // The bindings have already converted every restricted-double argument.
    // The source-started state is checked before the operation's range rules.
    if source_started(scope, node) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The audio source has already been started.",
        );
        return false;
    }
    if when < 0.0 || extra_times.iter().any(|value| *value < 0.0) {
        throw_range_error(scope, "Audio source start arguments must not be negative.");
        return false;
    }
    if let Some(context) = web_audio_object_slot(scope, node, CONTEXT)
        && (web_api_interfaces::AudioContext::is_instance(scope, context)
            || web_api_interfaces::OfflineAudioContext::is_instance(scope, context))
        && get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_none()
        && get_private_value(scope, context, REALTIME_GRAPH_CLOSED).is_none()
    {
        // A scheduled source can finish even without an audio connection.
        append_object(scope, context, SCHEDULED_SOURCES, node);
        notify_realtime_edit(scope, context);
    }
    let when = when.max(current_time(scope, node));
    set_web_audio_number_slot(scope, node, START_TIME, when);
    true
}

pub fn stop_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    when: f64,
) {
    if !source_started(scope, node) {
        throw_dom_exception(
            scope,
            "InvalidStateError",
            11,
            "The audio source has not been started.",
        );
        return;
    }
    if when < 0.0 {
        throw_range_error(scope, "Audio source stop time must not be negative.");
        return;
    }
    let when = when.max(current_time(scope, node));
    set_web_audio_number_slot(scope, node, STOP_TIME, when);
    #[cfg(feature = "audio-ext")]
    realtime::stop(scope, node, when);
    if let Some(context) = node_context(scope, node) {
        notify_realtime_edit(scope, context);
    }
}

fn notify_realtime_edit<'s>(scope: &mut v8::PinScope<'s, '_>, context: v8::Local<'s, v8::Object>) {
    if !web_api_interfaces::AudioContext::is_instance(scope, context) {
        return;
    }
    let wake = context
        .get_creation_context(scope)
        .and_then(|realm| realm.get_slot::<AudioRuntime>())
        .and_then(|runtime| runtime.realtime_graph_changed);
    if let Some(wake) = wake {
        wake(scope, context);
    }
}

pub fn needs_realtime_render<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> bool {
    has_rendering_sources(scope, context)
        || web_audio_array_slot(scope, context, ANALYSERS)
            .is_some_and(|entries| entries.length() != 0)
        || web_audio_object_slot(scope, context, DESTINATION)
            .and_then(|destination| web_audio_array_slot(scope, destination, INPUTS))
            .is_some_and(|inputs| inputs.length() != 0)
}

pub fn has_rendering_sources<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> bool {
    web_audio_array_slot(scope, context, SCHEDULED_SOURCES)
        .is_some_and(|sources| sources.length() != 0)
        || web_audio_array_slot(scope, context, SCRIPT_PROCESSORS)
            .is_some_and(|entries| entries.length() != 0)
        || objects(scope, context, WORKLETS)
            .into_iter()
            .any(|worklet| get_private_value(scope, worklet, WORKLET_RENDER_STATE).is_none())
}

pub fn close_realtime_graph<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) {
    let closed = v8::Boolean::new(scope, true);
    set_private_value(scope, context, REALTIME_GRAPH_CLOSED, closed.into());
    set_private_value(
        scope,
        context,
        SCHEDULED_SOURCES,
        v8::undefined(scope).into(),
    );
    clear_worklets(scope, context);
    set_private_value(
        scope,
        context,
        SCRIPT_PROCESSORS,
        v8::undefined(scope).into(),
    );
}

pub(super) fn current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> f64 {
    web_audio_object_slot(scope, object, CONTEXT)
        .map(|context| audio_context_current_time(scope, context))
        .unwrap_or(0.0)
}

pub struct AudioRender<'s> {
    pub buffer: Option<v8::Local<'s, v8::Object>>,
    pub observations: v8::Local<'s, v8::Array>,
    pub ended_sources: Vec<v8::Local<'s, v8::Object>>,
    pub script_events: v8::Local<'s, v8::Array>,
}

pub use dsp::RenderError;

const RENDER_NODE_ID: &str = "__moliAudioRenderNodeId";
const NEXT_RENDER_NODE_ID: &str = "__moliAudioNextRenderNodeId";
const SOURCE_ENDED: &str = "__moliAudioSourceEnded";

pub struct AudioRenderSession {
    render: dsp::RenderSession,
    quantum: usize,
    processing_limit: usize,
    chunk_length: usize,
    chunk_end: usize,
    rate: f64,
}

#[derive(Default)]
pub struct RealtimeAudioRenderCache {
    samples: buffer::RenderChannelCache,
}

pub fn offline_audio_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
) -> Option<usize> {
    let value = get_private_value(scope, context, OFFLINE_AUDIO_LENGTH_SLOT)?;
    v8::Local::<v8::Number>::try_from(value)
        .ok()
        .map(|number| number.value() as usize)
}

impl AudioRenderSession {
    pub fn new<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
        quantum: usize,
    ) -> Result<Self, RenderError> {
        let processing_limit = match offline_audio_length(scope, context) {
            Some(length) => dsp::RenderFrames::new(length, quantum)
                .ok_or(RenderError::Capacity)?
                .processing_frames(),
            None => usize::MAX,
        };
        let frames =
            dsp::RenderFrames::new(0, quantum).expect("Offline render quantum has been validated");
        let rate = web_audio_number_slot(scope, context, OFFLINE_AUDIO_SAMPLE_RATE_SLOT)
            .expect("OfflineAudioContext sample rate");
        Ok(Self {
            render: dsp::RenderSession::new(frames, rate),
            quantum,
            processing_limit,
            chunk_length: 0,
            chunk_end: 0,
            rate,
        })
    }

    pub fn frame(&self) -> usize {
        self.render.frame()
    }

    pub fn realtime(frame: usize, quantum: usize, rate: f64) -> Self {
        Self {
            render: dsp::RenderSession::streaming(frame, quantum, rate),
            quantum,
            processing_limit: usize::MAX,
            chunk_length: 0,
            chunk_end: frame,
            rate,
        }
    }

    pub fn chunk_end(&self) -> usize {
        self.chunk_end
    }

    pub fn set_script_processor_output<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        node: v8::Local<'s, v8::Object>,
        output: v8::Local<'s, v8::Object>,
    ) {
        if let Some(id) = web_audio_number_slot(scope, node, RENDER_NODE_ID) {
            let acquired = buffer::acquire(scope, output);
            let mut remaining = dsp::MAX_PCM_SAMPLES;
            if let Ok(channels) = buffer::render_channels(scope, acquired, &mut remaining, None) {
                self.render.set_script_processor_output(id as u32, channels);
            }
        }
    }

    pub fn start_chunk(&mut self, length: usize) -> Result<(), RenderError> {
        let frames = dsp::RenderFrames::new(length, self.quantum).ok_or(RenderError::Capacity)?;
        self.chunk_end = self
            .render
            .start_chunk(frames, self.processing_limit)
            .ok_or(RenderError::Capacity)?;
        self.chunk_length = length;
        Ok(())
    }
}

impl RealtimeAudioRenderCache {
    pub fn snapshot<'s>(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        context: v8::Local<'s, v8::Object>,
        session: &mut AudioRenderSession,
        end: usize,
    ) -> Result<
        (
            AudioRenderGraph,
            AudioRenderTargets<v8::Local<'s, v8::Object>>,
        ),
        RenderError,
    > {
        let end = script_processor_end(scope, context, session, end);
        let length = end - session.frame();
        let frames = dsp::RenderFrames::discard_output(length, session.quantum)
            .ok_or(RenderError::Capacity)?;
        session.chunk_end = session
            .render
            .start_chunk(frames, session.processing_limit)
            .ok_or(RenderError::Capacity)?;
        snapshot_graph(scope, context, session, end, Some(&mut self.samples))
    }
}

#[derive(Default)]
struct RenderNodes<'s> {
    objects: Vec<v8::Local<'s, v8::Object>>,
    ids: HashMap<v8::Local<'s, v8::Object>, usize>,
    waves: HashMap<v8::Local<'s, v8::Object>, Arc<dsp::PeriodicWave>>,
}

impl<'s> RenderNodes<'s> {
    fn id(&mut self, node: v8::Local<'s, v8::Object>) -> usize {
        *self.ids.entry(node).or_insert_with(|| {
            let id = self.objects.len();
            self.objects.push(node);
            id
        })
    }

    fn parameter(
        &mut self,
        scope: &mut v8::PinScope<'s, '_>,
        param: v8::Local<'s, v8::Object>,
        rate: f64,
    ) -> dsp::Param {
        let mut rendered = audio_param::render_value(scope, param, rate);
        for connection in connections(scope, param, INPUTS) {
            rendered.connect(self.id(connection.source), connection.output as usize);
        }
        rendered
    }
}

pub struct AudioRenderGraph {
    nodes: Vec<dsp::Node>,
    destination: usize,
    ids: Vec<u32>,
    end: usize,
    chunk_finished: bool,
}

pub struct AudioRenderTargets<T> {
    pub nodes: Vec<T>,
    scheduled_sources: Vec<T>,
}

impl<T> AudioRenderTargets<T> {
    pub fn map<U>(self, mut convert: impl FnMut(T) -> U) -> AudioRenderTargets<U> {
        AudioRenderTargets {
            nodes: self.nodes.into_iter().map(&mut convert).collect(),
            scheduled_sources: self.scheduled_sources.into_iter().map(convert).collect(),
        }
    }
}

pub struct AudioRenderedGraph {
    observations: Vec<(usize, dsp::Observation)>,
    end: usize,
    chunk_finished: bool,
}

impl AudioRenderGraph {
    pub fn end_frame(&self) -> usize {
        self.end
    }

    pub fn has_worklets(&self) -> bool {
        self.nodes
            .iter()
            .any(|node| matches!(node.processor, dsp::Processor::Worklet(_)))
    }

    pub fn render(
        self,
        session: &mut AudioRenderSession,
        worklets: Option<&mut dyn dsp::WorkletRenderer>,
    ) -> Result<AudioRenderedGraph, RenderError> {
        Ok(AudioRenderedGraph {
            observations: session.render.render_until_with_worklets(
                self.nodes,
                self.destination,
                self.end,
                &self.ids,
                worklets,
            )?,
            end: self.end,
            chunk_finished: self.chunk_finished,
        })
    }
}

pub fn snapshot_offline_graph<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: &mut AudioRenderSession,
    end: usize,
) -> Result<
    (
        AudioRenderGraph,
        AudioRenderTargets<v8::Local<'s, v8::Object>>,
    ),
    RenderError,
> {
    let end = script_processor_end(scope, context, session, end);
    snapshot_graph(scope, context, session, end, None)
}

fn script_processor_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: &AudioRenderSession,
    end: usize,
) -> usize {
    objects(scope, context, SCRIPT_PROCESSORS)
        .into_iter()
        .fold(end, |end, node| {
            let id = render_node_id(scope, context, node);
            let size = node::script_processor_buffer_size(scope, node)
                .expect("connected ScriptProcessorNode buffer size");
            end.min(session.render.script_processor_boundary(id, size))
        })
}

fn snapshot_graph<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: &mut AudioRenderSession,
    end: usize,
    mut realtime_samples: Option<&mut buffer::RenderChannelCache>,
) -> Result<
    (
        AudioRenderGraph,
        AudioRenderTargets<v8::Local<'s, v8::Object>>,
    ),
    RenderError,
> {
    let (length, processing_length, rate) =
        (session.chunk_length, session.processing_limit, session.rate);
    let realtime = realtime_samples.is_some();
    if let Some(cache) = realtime_samples.as_mut() {
        cache.begin_snapshot();
    }
    let finished = end == processing_length;
    let chunk_finished = !realtime && end == session.chunk_end;
    let segmented = session.frame() != 0 || !finished;
    let channels = web_audio_number_slot(scope, context, OFFLINE_AUDIO_CHANNEL_COUNT_SLOT)
        .unwrap_or(2.0) as usize;
    let destination =
        web_audio_object_slot(scope, context, DESTINATION).expect("AudioContext destination");
    let mut nodes = RenderNodes::default();
    let destination_id = nodes.id(destination);
    let scheduled_sources = objects(scope, context, SCHEDULED_SOURCES);
    for &source in &scheduled_sources {
        if web_api_interfaces::AudioBufferSourceNode::is_instance(scope, source)
            || (segmented && web_api_interfaces::OscillatorNode::is_instance(scope, source))
        {
            nodes.id(source);
        }
    }
    for analyser in objects(scope, context, ANALYSERS) {
        // Analyser nodes can be pulled even without an output connection.
        if realtime || objects(scope, analyser, OUTPUTS).is_empty() {
            nodes.id(analyser);
        }
    }
    for worklet in objects(scope, context, WORKLETS) {
        nodes.id(worklet);
    }
    for processor in objects(scope, context, SCRIPT_PROCESSORS) {
        nodes.id(processor);
    }
    let mut graph = Vec::new();
    let mut node_ids = Vec::new();
    let mut remaining_samples =
        dsp::MAX_PCM_SAMPLES.saturating_sub(length.saturating_mul(channels));
    while let Some(&node) = nodes.objects.get(graph.len()) {
        let is_destination = node == destination;
        if segmented {
            node_ids.push(render_node_id(scope, context, node));
        }
        let mut inputs: Vec<_> = connections(scope, node, INPUTS)
            .into_iter()
            .map(|connection| dsp::InputConnection {
                source: nodes.id(connection.source),
                output: connection.output as usize,
                input: connection.input as usize,
            })
            .collect();
        let mut processor = if is_destination {
            dsp::Processor::Destination
        } else if let Some(id) = worklet_id(scope, node) {
            let counts = web_audio_array_slot(scope, node, WORKLET_OUTPUT_CHANNELS).map(|values| {
                (0..values.length())
                    .map(|index| {
                        let value = values
                            .get_index(scope, index)
                            .expect("Worklet channel count");
                        v8::Local::<v8::Uint32>::try_from(value)
                            .expect("Worklet channel count")
                            .value() as usize
                    })
                    .collect()
            });
            let parameters = worklet_parameters(scope, node)
                .into_iter()
                .map(|(name, param)| {
                    let mut utf16 = vec![0; name.length()];
                    name.write_v2(scope, 0, &mut utf16, v8::WriteFlags::empty());
                    (utf16, nodes.parameter(scope, param, rate))
                })
                .collect();
            let mut worklet = dsp::Worklet::new(
                id,
                node::input_count(scope, node) as usize,
                node::output_count(scope, node) as usize,
                counts,
                parameters,
            );
            worklet.state = worklet_state(scope, node);
            dsp::Processor::Worklet(Box::new(worklet))
        } else if let Some(processor) = node::script_processor(scope, node) {
            dsp::Processor::ScriptProcessor(Box::new(processor))
        } else {
            processor(
                scope,
                node,
                processing_length,
                rate,
                &mut remaining_samples,
                &mut nodes,
                realtime_samples
                    .as_deref_mut()
                    .map(|cache| (node_ids[graph.len()], cache)),
            )?
        };
        if realtime && matches!(processor, dsp::Processor::Unsupported) {
            // These inputs have no native samples to supply to the realtime graph.
            processor = dsp::Processor::Silent;
            inputs.clear();
        }
        graph.push(dsp::Node {
            inputs,
            channels: node::render_channels(
                scope,
                node,
                (is_destination && !realtime).then_some(channels),
            ),
            processor,
        });
    }

    if let Some(cache) = realtime_samples {
        cache.finish_snapshot();
        let live: HashSet<_> = node_ids.iter().copied().collect();
        session.render.retain_nodes(&live);
    }
    Ok((
        AudioRenderGraph {
            nodes: graph,
            destination: destination_id,
            ids: node_ids,
            end,
            chunk_finished,
        },
        AudioRenderTargets {
            nodes: nodes.objects,
            scheduled_sources,
        },
    ))
}

fn worklet_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Vec<(v8::Local<'s, v8::String>, v8::Local<'s, v8::Object>)> {
    let parameters = web_audio_object_slot(scope, node, worklet_param_map::NODE_PARAMETERS)
        .expect("AudioWorkletNode parameters");
    let entries = worklet_param_map::backing(scope, parameters).as_array(scope);
    (0..entries.length())
        .step_by(2)
        .map(|index| {
            let name = entries.get_index(scope, index).expect("AudioParam name");
            let value = entries.get_index(scope, index + 1).expect("AudioParam");
            (
                v8::Local::<v8::String>::try_from(name).expect("AudioParam name"),
                v8::Local::<v8::Object>::try_from(value).expect("AudioParam"),
            )
        })
        .collect()
}

pub fn publish_rendered_graph<'s>(
    rendered: AudioRenderedGraph,
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    session: &mut AudioRenderSession,
    targets: &AudioRenderTargets<v8::Local<'s, v8::Object>>,
) -> AudioRender<'s> {
    let AudioRenderedGraph {
        observations: rendered,
        end,
        chunk_finished,
    } = rendered;
    let (length, rate) = (session.chunk_length, session.rate);
    let finished = end == session.processing_limit;
    let realm = context
        .get_creation_context(scope)
        .expect("Audio context realm");
    let scope = &mut v8::ContextScope::new(scope, realm);
    let buffer = chunk_finished
        .then(|| buffer::from_pcm_bytes(scope, length, rate, session.render.take_channels()));
    let mut observations = Vec::new();
    let mut ended_buffers = HashMap::new();
    let mut script_events = Vec::new();
    for (id, observation) in rendered {
        let node = targets.nodes[id];
        match observation {
            dsp::Observation::Waveform(samples) => {
                observations.push(node.into());
                observations.push(buffer::sample_view(scope, samples).into());
            }
            dsp::Observation::OscillatorParameters(values) => {
                let parameters = oscillator::render_parameters(scope, node);
                stage_parameters(scope, &mut observations, parameters, values);
            }
            dsp::Observation::ConstantSourceOffset(value) => {
                let offset = source::constant_source_offset(scope, node);
                stage_parameters(scope, &mut observations, [offset], [value]);
            }
            dsp::Observation::Gain(value) => {
                let gain = gain::gain_parameter(scope, node);
                stage_parameters(scope, &mut observations, [gain], [value]);
            }
            dsp::Observation::DelayTime(value) | dsp::Observation::StereoPan(value) => {
                let param = param_nodes::parameter(scope, node);
                stage_parameters(scope, &mut observations, [param], [value]);
            }
            dsp::Observation::PannerParameters(values) => {
                let parameters = panner::render_parameters(scope, node);
                stage_parameters(scope, &mut observations, parameters, values);
            }
            dsp::Observation::BiquadParameters(values) => {
                let parameters = biquad::render_parameters(scope, node);
                stage_parameters(scope, &mut observations, parameters, values);
            }
            dsp::Observation::BufferSource {
                parameters,
                ended_at,
            } => {
                if let Some(values) = parameters {
                    let parameters = source::buffer_source_parameters(scope, node);
                    stage_parameters(scope, &mut observations, parameters, values);
                }
                if let Some(frame) = ended_at {
                    ended_buffers.insert(node, frame as f64 / rate);
                }
            }
            dsp::Observation::Compressor {
                reduction,
                parameters: values,
            } => {
                observations.push(node.into());
                observations.push(v8::Number::new(scope, reduction).into());
                let parameters = compressor::render_parameters(scope, node);
                stage_parameters(scope, &mut observations, parameters, values);
            }
            dsp::Observation::Worklet { parameters, state } => {
                let state = match state {
                    dsp::WorkletState::ActiveSource => v8::undefined(scope).into(),
                    dsp::WorkletState::InactiveSource => v8str(scope, "inactive").into(),
                    dsp::WorkletState::Failed => v8str(scope, "failed").into(),
                };
                set_private_value(scope, node, WORKLET_RENDER_STATE, state);
                for ((_, param), value) in
                    worklet_parameters(scope, node).into_iter().zip(parameters)
                {
                    observations.push(param.into());
                    observations.push(v8::Number::new(scope, f64::from(value)).into());
                }
            }
            dsp::Observation::ScriptProcessor(block) => {
                let pcm = block
                    .input
                    .into_iter()
                    .map(|samples| samples.into_iter().flat_map(f32::to_ne_bytes).collect())
                    .collect();
                let input = buffer::from_pcm_bytes(scope, block.frames, rate, pcm);
                let silence = vec![vec![0; block.frames * size_of::<f32>()]; block.output_channels];
                let output = buffer::from_pcm_bytes(scope, block.frames, rate, silence);
                if let Some(event) = crate::events::audio::new_audio_processing_event(
                    scope,
                    input,
                    output,
                    block.playback_frame as f64 / rate,
                ) {
                    script_events.push(node.into());
                    script_events.push(event.into());
                    script_events.push(output.into());
                }
            }
        }
    }

    let mut ended = Vec::new();
    for &source in &targets.scheduled_sources {
        let time = if end == 0 {
            None
        } else if web_api_interfaces::AudioBufferSourceNode::is_instance(scope, source) {
            ended_buffers.remove(&source)
        } else {
            web_audio_number_slot(scope, source, STOP_TIME)
                .filter(|&stop| stop.is_finite() && dsp::first_frame(stop, rate) <= end)
        };
        if let Some(time) = time {
            let finished = v8::Boolean::new(scope, true);
            set_private_value(scope, source, SOURCE_ENDED, finished.into());
            ended.push((time, source));
        }
    }
    let pending = if finished {
        Vec::new()
    } else {
        // A worklet may post messages that schedule more sources while rendering.
        let ended_sources: HashSet<_> = ended.iter().map(|&(_, source)| source).collect();
        objects(scope, context, SCHEDULED_SOURCES)
            .into_iter()
            .filter(|source| !ended_sources.contains(source))
            .map(Into::into)
            .collect::<Vec<_>>()
    };
    let remaining_sources = if pending.is_empty() {
        v8::undefined(scope).into()
    } else {
        v8::Array::new_with_elements(scope, &pending).into()
    };
    set_private_value(scope, context, SCHEDULED_SOURCES, remaining_sources);
    ended.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    AudioRender {
        buffer,
        observations: v8::Array::new_with_elements(scope, &observations),
        ended_sources: ended.into_iter().map(|(_, source)| source).collect(),
        script_events: v8::Array::new_with_elements(scope, &script_events),
    }
}

fn render_node_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    node: v8::Local<'s, v8::Object>,
) -> u32 {
    if let Some(id) = web_audio_number_slot(scope, node, RENDER_NODE_ID) {
        return id as u32;
    }
    let id = web_audio_number_slot(scope, context, NEXT_RENDER_NODE_ID).unwrap_or(0.0) as u32;
    let next = id.checked_add(1).expect("audio graph identity counter");
    set_web_audio_number_slot(scope, context, NEXT_RENDER_NODE_ID, f64::from(next));
    set_web_audio_number_slot(scope, node, RENDER_NODE_ID, f64::from(id));
    id
}

fn processor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    processing_length: usize,
    rate: f64,
    remaining_samples: &mut usize,
    nodes: &mut RenderNodes<'s>,
    cache: Option<(u32, &mut buffer::RenderChannelCache)>,
) -> Result<dsp::Processor, dsp::RenderError> {
    let instance = WebApiInstance::from_object(scope, node);
    if let Some(start) = web_audio_number_slot(scope, node, START_TIME) {
        if get_private_value(scope, node, SOURCE_ENDED).is_some() {
            return Ok(dsp::Processor::Silent);
        }
        let stop = web_audio_number_slot(scope, node, STOP_TIME).unwrap_or(f64::INFINITY);
        if start.is_finite()
            && instance.is_some_and(|i| {
                i.implements(scope, web_api_interfaces::AudioBufferSourceNode::DESCRIPTOR)
            })
        {
            let schedule = dsp::BufferSourceSchedule::new(start, stop, rate);
            let parameters = source::buffer_source_parameters(scope, node)
                .map(|param| nodes.parameter(scope, param, rate));
            let source = source::render_buffer_source(
                scope,
                node,
                schedule,
                processing_length,
                rate,
                remaining_samples,
                parameters,
                cache,
            )?;
            return Ok(dsp::Processor::BufferSource(Box::new(source)));
        }
        let first = dsp::first_frame(start, rate);
        let end = dsp::first_frame(stop, rate);
        if first >= end.min(processing_length) {
            return Ok(dsp::Processor::Silent);
        }
        if instance.is_some_and(|i| {
            i.implements(scope, web_api_interfaces::ConstantSourceNode::DESCRIPTOR)
        }) {
            let offset = source::constant_source_offset(scope, node);
            return Ok(dsp::Processor::ConstantSource(Box::new(
                dsp::ConstantSource::new(nodes.parameter(scope, offset, rate), first, end),
            )));
        }
        return Ok(
            if instance.is_some_and(|i| {
                i.implements(scope, web_api_interfaces::OscillatorNode::DESCRIPTOR)
            }) {
                let waveform =
                    oscillator::render_waveform(scope, node, &mut nodes.waves, remaining_samples)?;
                let [frequency, detune] = oscillator::render_parameters(scope, node)
                    .map(|param| nodes.parameter(scope, param, rate));
                dsp::Processor::Oscillator(Box::new(dsp::Oscillator::new(
                    waveform, frequency, detune, start, stop, rate,
                )))
            } else {
                dsp::Processor::Silent
            },
        );
    }
    if instance
        .is_some_and(|i| i.implements(scope, web_api_interfaces::ChannelMergerNode::DESCRIPTOR))
    {
        return Ok(dsp::Processor::ChannelMerger(
            node::input_count(scope, node) as usize,
        ));
    }
    if instance
        .is_some_and(|i| i.implements(scope, web_api_interfaces::ChannelSplitterNode::DESCRIPTOR))
    {
        return Ok(dsp::Processor::ChannelSplitter);
    }
    if instance.is_some_and(|i| i.implements(scope, web_api_interfaces::GainNode::DESCRIPTOR)) {
        let gain = gain::gain_parameter(scope, node);
        return Ok(dsp::Processor::Gain(Box::new(
            nodes.parameter(scope, gain, rate),
        )));
    }
    if instance
        .is_some_and(|i| i.implements(scope, web_api_interfaces::StereoPannerNode::DESCRIPTOR))
    {
        let pan = param_nodes::parameter(scope, node);
        return Ok(dsp::Processor::StereoPanner(Box::new(
            nodes.parameter(scope, pan, rate),
        )));
    }
    if instance.is_some_and(|i| i.implements(scope, web_api_interfaces::PannerNode::DESCRIPTOR)) {
        let settings = panner::settings(scope, node);
        let parameters =
            panner::render_parameters(scope, node).map(|param| nodes.parameter(scope, param, rate));
        return Ok(dsp::Processor::Panner(Box::new(dsp::Panner::new(
            parameters, settings, rate,
        ))));
    }
    if instance.is_some_and(|i| i.implements(scope, web_api_interfaces::DelayNode::DESCRIPTOR)) {
        let time = param_nodes::parameter(scope, node);
        return Ok(dsp::Processor::Delay(Box::new(dsp::Delay::new(
            nodes.parameter(scope, time, rate),
        ))));
    }
    if instance.is_some_and(|i| {
        i.implements(
            scope,
            web_api_interfaces::DynamicsCompressorNode::DESCRIPTOR,
        )
    }) {
        let parameters = compressor::render_parameters(scope, node)
            .map(|param| nodes.parameter(scope, param, rate));
        return Ok(dsp::Processor::Compressor(Box::new(dsp::Compressor::new(
            parameters,
        ))));
    }
    if instance
        .is_some_and(|i| i.implements(scope, web_api_interfaces::BiquadFilterNode::DESCRIPTOR))
    {
        let parameters =
            biquad::render_parameters(scope, node).map(|param| nodes.parameter(scope, param, rate));
        return Ok(dsp::Processor::Biquad(Box::new(biquad::render_biquad(
            scope, node, parameters,
        ))));
    }
    if instance.is_some_and(|i| i.implements(scope, web_api_interfaces::IIRFilterNode::DESCRIPTOR))
    {
        return Ok(dsp::Processor::Iir(Box::new(iir::render_filter(
            scope, node,
        ))));
    }
    if instance.is_some_and(|i| i.implements(scope, web_api_interfaces::WaveShaperNode::DESCRIPTOR))
    {
        let shaper = wave_shaper::render_shaper(scope, node, remaining_samples)?;
        return Ok(dsp::Processor::WaveShaper(Box::new(shaper)));
    }
    if instance.is_some_and(|i| i.implements(scope, web_api_interfaces::ConvolverNode::DESCRIPTOR))
    {
        return convolver::render_convolver(scope, node, remaining_samples, cache);
    }
    if get_private_value(scope, node, analyser::FFT_SIZE).is_some() {
        return Ok(dsp::Processor::Analyser);
    }
    Ok(dsp::Processor::Unsupported)
}

fn stage_parameters<'s, const N: usize>(
    scope: &mut v8::PinScope<'s, '_>,
    observations: &mut Vec<v8::Local<'s, v8::Value>>,
    parameters: [v8::Local<'s, v8::Object>; N],
    values: [f32; N],
) {
    for (parameter, value) in parameters.into_iter().zip(values) {
        if audio_param::stage_render_value(scope, parameter, value) {
            // The value lives on the parameter so later control writes can cancel it.
            observations.push(parameter.into());
            observations.push(v8::undefined(scope).into());
        }
    }
}

pub fn publish_observations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    observations: v8::Local<'s, v8::Array>,
) {
    for index in (0..observations.length()).step_by(2) {
        let node = observations
            .get_index(scope, index)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
            .expect("Offline observation node");
        let value = observations
            .get_index(scope, index + 1)
            .expect("Offline observation value");
        if value.is_undefined() {
            audio_param::publish_render_value(scope, node);
        } else if let Ok(reduction) = v8::Local::<v8::Number>::try_from(value) {
            compressor::publish_reduction(scope, node, reduction.value());
        } else {
            analyser::publish_waveform(scope, node, value);
        }
    }
}
