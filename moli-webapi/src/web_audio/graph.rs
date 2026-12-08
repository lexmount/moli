//! Audio connections, source schedules, and the host adapter for offline DSP.

use super::*;
use moli_webapi_declare::WebApiInstance;
use std::collections::HashMap;

#[cfg(feature = "audio-ext")]
pub mod realtime;

const CONTEXT: &str = "__moliAudioNodeContext";
const ANALYSERS: &str = "__moliAudioContextActiveAnalysers";
const SCHEDULED_CONSTANT_SOURCES: &str = "__moliOfflineAudioScheduledConstantSources";
const DESTINATION: &str = "__moliAudioContextDestination";
const INPUTS: &str = "__moliAudioNodeInputs";
const OUTPUTS: &str = "__moliAudioNodeOutputs";
const EDGE_SOURCE: &str = "__moliAudioConnectionSource";
const EDGE_DESTINATION: &str = "__moliAudioConnectionDestination";
const EDGE_OUTPUT: &str = "__moliAudioConnectionOutput";
const EDGE_INPUT: &str = "__moliAudioConnectionInput";
const START_TIME: &str = "__moliAudioSourceStartTime";
const OFFLINE_BUFFER_SOURCES: &str = "__moliOfflineBufferSources";
const STOP_TIME: &str = "__moliAudioSourceStopTime";
const UNSUPPORTED_PROCESSOR: &str = "__moliAudioNodeNeedsProcessingBackend";
const UNSUPPORTED_GENERATOR: &str = "__moliAudioNodeNeedsGenerationBackend";

pub fn set_unsupported_generator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    required: bool,
) {
    set_private_value(
        scope,
        node,
        UNSUPPORTED_GENERATOR,
        v8::Boolean::new(scope, required).into(),
    );
}

pub fn mark_unsupported_processor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) {
    let required = v8::Boolean::new(scope, true);
    set_private_value(scope, node, UNSUPPORTED_PROCESSOR, required.into());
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

pub(super) fn current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    endpoint: v8::Local<'s, v8::Object>,
) -> f64 {
    let context =
        web_audio_object_slot(scope, endpoint, CONTEXT).expect("audio graph endpoint context");
    context::current_time(scope, context)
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

fn input_nodes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> Vec<v8::Local<'s, v8::Object>> {
    connections(scope, node, INPUTS)
        .into_iter()
        .map(|connection| connection.source)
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
struct DisconnectOutputArgs {
    #[webidl(required)]
    output: u32,
}

pub fn connect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<v8::Local<'s, v8::Object>> {
    let parsed = webidl::parse_args::<ConnectArgs>(scope, args)?;
    let destination = parsed.destination;
    let context = node_context(scope, source)?;
    let target_context = node_context(scope, destination)?;
    let output = parsed.output;
    let input = parsed.input;
    let output_count = node::output_count(scope, source);
    let input_count = node::input_count(scope, destination);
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
        return Some(destination);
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
        // Track candidates for offline automatic pull: analysers with input
        // can process even without an output connection.
        add_edge(scope, context, ANALYSERS, destination);
    }
    Some(destination)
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
    for connection in selected {
        remove_edge(scope, source, OUTPUTS, connection.record);
        remove_edge(scope, connection.destination, INPUTS, connection.record);
        if get_private_value(scope, connection.destination, analyser::FFT_SIZE).is_some()
            && objects(scope, connection.destination, INPUTS).is_empty()
        {
            remove_edge(scope, context, ANALYSERS, connection.destination);
        }
    }
    #[cfg(feature = "audio-ext")]
    realtime::routing_changed(scope, context);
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
        if args.length() == 1 {
            // Only the single argument overload can select an output by number.
            // Preserve the original wrapper when matching it against graph edges.
            let destination = v8::Local::<v8::Object>::try_from(args.get(0))
                .ok()
                .and_then(|object| {
                    WebApiInstance::from_object(scope, object).map(|id| (object, id))
                });
            match destination {
                Some((node, id))
                    if id.implements(scope, web_api_interfaces::AudioNode::DESCRIPTOR) =>
                {
                    node_context(scope, node)?;
                    return Some(Self {
                        destination: Some(node),
                        ..Self::default()
                    });
                }
                // Keep AudioParam on the interface conversion path. It must
                // never be coerced to an output number.
                Some((_, id))
                    if id.implements(scope, web_api_interfaces::AudioParam::DESCRIPTOR) => {}
                _ => {
                    let parsed = webidl::parse_args::<DisconnectOutputArgs>(scope, args)?;
                    return Some(Self {
                        output: Some(parsed.output),
                        ..Self::default()
                    });
                }
            }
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
    set_web_audio_number_slot(scope, node, START_TIME, when);
    if web_api_interfaces::AudioBufferSourceNode::is_instance(scope, node)
        && let Some(context) = node_context(scope, node)
        && web_api_interfaces::OfflineAudioContext::is_instance(scope, context)
    {
        add_edge(scope, context, OFFLINE_BUFFER_SOURCES, node);
    }
    if web_api_interfaces::ConstantSourceNode::is_instance(scope, node)
        && let Some(context) = web_audio_object_slot(scope, node, CONTEXT)
        && web_api_interfaces::OfflineAudioContext::is_instance(scope, context)
        && get_private_value(scope, context, OFFLINE_AUDIO_RENDERED_SLOT).is_none()
    {
        // A scheduled source can finish even without an audio connection.
        append_object(scope, context, SCHEDULED_CONSTANT_SOURCES, node);
    }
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
    set_web_audio_number_slot(scope, node, STOP_TIME, when);
    #[cfg(feature = "audio-ext")]
    realtime::stop(scope, node, when);
}

pub struct OfflineRender<'s> {
    pub(super) duration: f64,
    pub buffer: v8::Local<'s, v8::Object>,
    pub observations: v8::Local<'s, v8::Array>,
    pub ended_sources: Vec<v8::Local<'s, v8::Object>>,
}

pub(super) fn render_offline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    quantum: usize,
) -> Option<OfflineRender<'s>> {
    let length = web_audio_number_slot(scope, context, OFFLINE_AUDIO_LENGTH_SLOT)? as usize;
    let Some(frames) = dsp::RenderFrames::new(length, quantum) else {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "The requested offline audio render is too large.",
        );
        return None;
    };
    let rate = web_audio_number_slot(scope, context, OFFLINE_AUDIO_SAMPLE_RATE_SLOT)?;
    let processing_length = frames.processing_frames();
    let channels =
        web_audio_number_slot(scope, context, OFFLINE_AUDIO_CHANNEL_COUNT_SLOT)? as usize;
    let destination = web_audio_object_slot(scope, context, DESTINATION)?;
    let mut objects_by_id = vec![destination];
    let mut ids = HashMap::from([(destination, 0)]);
    for analyser in objects(scope, context, ANALYSERS) {
        // Analyser nodes can be pulled even without an output connection.
        if objects(scope, analyser, OUTPUTS).is_empty() {
            ids.insert(analyser, objects_by_id.len());
            objects_by_id.push(analyser);
        }
    }
    for source in objects(scope, context, OFFLINE_BUFFER_SOURCES) {
        ids.entry(source).or_insert_with(|| {
            let id = objects_by_id.len();
            objects_by_id.push(source);
            id
        });
    }
    let mut graph = Vec::new();
    let mut remaining_snapshot_samples = dsp::MAX_PCM_BYTES / size_of::<f32>();
    let mut periodic_waves = HashMap::new();
    while let Some(&node) = objects_by_id.get(graph.len()) {
        let is_destination = node == destination;
        let instance = WebApiInstance::from_object(scope, node);
        let inputs = input_nodes(scope, node)
            .into_iter()
            .map(|input| {
                *ids.entry(input).or_insert_with(|| {
                    let id = objects_by_id.len();
                    objects_by_id.push(input);
                    id
                })
            })
            .collect();
        graph.push(dsp::Node {
            inputs,
            channels: node::render_channels(scope, node, is_destination.then_some(channels)),
            processor: if is_destination {
                dsp::Processor::Destination
            } else if instance.is_some_and(|i| {
                i.implements(scope, web_api_interfaces::WaveShaperNode::DESCRIPTOR)
            }) {
                let Ok(shaper) =
                    wave_shaper::render_shaper(scope, node, &mut remaining_snapshot_samples)
                else {
                    throw_dom_exception(
                        scope,
                        "NotSupportedError",
                        9,
                        "The requested offline audio render is too large.",
                    );
                    return None;
                };
                dsp::Processor::WaveShaper(Box::new(shaper))
            } else if instance.is_some_and(|i| {
                i.implements(scope, web_api_interfaces::AudioBufferSourceNode::DESCRIPTOR)
            }) {
                if let Some(start) =
                    web_audio_number_slot(scope, node, START_TIME).filter(|time| time.is_finite())
                {
                    let stop =
                        web_audio_number_slot(scope, node, STOP_TIME).unwrap_or(f64::INFINITY);
                    let schedule = dsp::BufferSourceSchedule::new(start, stop, rate);
                    let Ok(source) = source::render_buffer_source(
                        scope,
                        node,
                        schedule,
                        frames.processing_frames(),
                        rate,
                        &mut remaining_snapshot_samples,
                    ) else {
                        throw_dom_exception(
                            scope,
                            "NotSupportedError",
                            9,
                            "The requested offline audio render is too large.",
                        );
                        return None;
                    };
                    dsp::Processor::BufferSource(Box::new(source))
                } else {
                    dsp::Processor::Silent
                }
            } else if instance.is_some_and(|i| {
                i.implements(scope, web_api_interfaces::OscillatorNode::DESCRIPTOR)
            }) {
                let start = web_audio_number_slot(scope, node, START_TIME).unwrap_or(f64::INFINITY);
                let stop = web_audio_number_slot(scope, node, STOP_TIME).unwrap_or(f64::INFINITY);
                if dsp::first_frame(start, rate)
                    >= dsp::first_frame(stop, rate).min(frames.processing_frames())
                {
                    dsp::Processor::Silent
                } else {
                    let Ok(oscillator) = oscillator::render_oscillator(
                        scope,
                        node,
                        start,
                        stop,
                        rate,
                        &mut periodic_waves,
                        &mut remaining_snapshot_samples,
                    ) else {
                        throw_dom_exception(
                            scope,
                            "NotSupportedError",
                            9,
                            "The requested offline audio render is too large.",
                        );
                        return None;
                    };
                    dsp::Processor::Oscillator(Box::new(oscillator))
                }
            } else {
                processor(scope, node, instance, processing_length, rate)
            },
        });
    }

    let rendered = match dsp::render(graph, 0, frames, rate) {
        Ok(rendered) => rendered,
        Err(error) => {
            let message = match error {
                dsp::RenderError::Unsupported => {
                    "Offline PCM rendering for this audio graph is not implemented."
                }
                dsp::RenderError::Capacity => "The requested offline audio render is too large.",
            };
            throw_dom_exception(scope, "NotSupportedError", 9, message);
            return None;
        }
    };

    let realm = context
        .get_creation_context(scope)
        .expect("Audio context realm");
    let scope = &mut v8::ContextScope::new(scope, realm);
    let buffer = buffer::rendered(scope, length, rate, rendered.channels);
    let mut observations = Vec::new();
    let mut ended_sources = Vec::new();
    for (id, observation) in rendered.observations {
        let node = objects_by_id[id];
        match observation {
            dsp::Observation::Waveform(samples) => {
                observations.push(node.into());
                observations.push(buffer::sample_view(scope, samples).into());
            }
            dsp::Observation::BufferSource { parameters, ended } => {
                let targets = source::buffer_source_parameters(scope, node);
                stage_parameters(scope, &mut observations, targets, parameters);
                if let Some(frame) = ended {
                    ended_sources.push((frame as f64 / rate, node));
                }
            }
            dsp::Observation::Gain(value) => {
                let gain = gain::gain_parameter(scope, node);
                stage_parameters(scope, &mut observations, [gain], [value]);
            }
            dsp::Observation::OscillatorParameters(values) => {
                let parameters = oscillator::render_parameters(scope, node);
                stage_parameters(scope, &mut observations, parameters, values);
            }
            dsp::Observation::BiquadParameters(values) => {
                let parameters = biquad::render_parameters(scope, node);
                stage_parameters(scope, &mut observations, parameters, values);
            }
            dsp::Observation::PannerParameters(values) => {
                let parameters = panner::render_parameters(scope, node);
                stage_parameters(scope, &mut observations, parameters, values);
            }
            dsp::Observation::StereoPan(value) => {
                let pan = param_nodes::stereo_pan_parameter(scope, node);
                stage_parameters(scope, &mut observations, [pan], [value]);
            }
            dsp::Observation::ConstantSourceOffset(value) => {
                let offset = source::constant_source_offset(scope, node);
                stage_parameters(scope, &mut observations, [offset], [value]);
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
        }
    }

    ended_sources.extend(take_ended_constant_sources(scope, context, processing_length, rate));
    ended_sources.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    let undefined = v8::undefined(scope);
    set_private_value(scope, context, OFFLINE_BUFFER_SOURCES, undefined.into());
    Some(OfflineRender {
        duration: rendered.duration,
        buffer,
        observations: v8::Array::new_with_elements(scope, &observations),
        ended_sources: ended_sources.into_iter().map(|(_, node)| node).collect(),
    })
}

fn take_ended_constant_sources<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    processing_length: usize,
    rate: f64,
) -> Vec<(f64, v8::Local<'s, v8::Object>)> {
    let sources = objects(scope, context, SCHEDULED_CONSTANT_SOURCES);
    set_private_value(
        scope,
        context,
        SCHEDULED_CONSTANT_SOURCES,
        v8::undefined(scope).into(),
    );
    sources
        .into_iter()
        .filter_map(|source| {
            let stop = web_audio_number_slot(scope, source, STOP_TIME)?;
            (stop.is_finite() && dsp::first_frame(stop, rate) <= processing_length)
                .then_some((stop, source))
        })
        .collect()
}

fn processor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    instance: Option<WebApiInstance<'s>>,
    processing_length: usize,
    rate: f64,
) -> dsp::Processor {
    if get_private_value(scope, node, UNSUPPORTED_GENERATOR)
        .is_some_and(|value| value.boolean_value(scope))
    {
        return dsp::Processor::Unsupported {
            generates_signal: true,
        };
    }
    if get_private_value(scope, node, UNSUPPORTED_PROCESSOR)
        .is_some_and(|value| value.boolean_value(scope))
    {
        return dsp::Processor::Unsupported {
            generates_signal: false,
        };
    }
    if instance
        .is_some_and(|i| i.implements(scope, web_api_interfaces::BiquadFilterNode::DESCRIPTOR))
    {
        return dsp::Processor::Biquad(Box::new(biquad::render_biquad(scope, node, rate)));
    }
    if instance.is_some_and(|i| i.implements(scope, web_api_interfaces::IIRFilterNode::DESCRIPTOR))
    {
        return dsp::Processor::Iir(Box::new(iir::render_filter(scope, node)));
    }
    if let Some(start) = web_audio_number_slot(scope, node, START_TIME) {
        let stop = web_audio_number_slot(scope, node, STOP_TIME).unwrap_or(f64::INFINITY);
        let first = dsp::first_frame(start, rate);
        let end = dsp::first_frame(stop, rate);
        if first >= end.min(processing_length) {
            return dsp::Processor::Silent;
        }
        if web_api_interfaces::ConstantSourceNode::is_instance(scope, node) {
            let offset = source::constant_source_offset(scope, node);
            return dsp::Processor::ConstantSource(Box::new(dsp::ConstantSource::new(
                audio_param::render_value(scope, offset, rate),
                first,
                end,
            )));
        }
        return dsp::Processor::Silent;
    }
    if instance.is_some_and(|i| i.implements(scope, web_api_interfaces::GainNode::DESCRIPTOR)) {
        let parameter = gain::gain_parameter(scope, node);
        return dsp::Processor::Gain(Box::new(audio_param::render_value(scope, parameter, rate)));
    }
    if instance.is_some_and(|i| {
        i.implements(
            scope,
            web_api_interfaces::DynamicsCompressorNode::DESCRIPTOR,
        )
    }) {
        return dsp::Processor::Compressor(Box::new(compressor::render_compressor(
            scope, node, rate,
        )));
    }
    if instance.is_some_and(|i| i.implements(scope, web_api_interfaces::PannerNode::DESCRIPTOR)) {
        let Some(settings) = panner::settings(scope, node) else {
            return dsp::Processor::Unsupported {
                generates_signal: false,
            };
        };
        let parameters = panner::render_parameters(scope, node)
            .map(|param| audio_param::render_value(scope, param, rate));
        return dsp::Processor::Panner(Box::new(dsp::Panner::new(parameters, settings)));
    }
    if instance
        .is_some_and(|i| i.implements(scope, web_api_interfaces::StereoPannerNode::DESCRIPTOR))
    {
        let parameter = param_nodes::stereo_pan_parameter(scope, node);
        return dsp::Processor::StereoPanner(Box::new(audio_param::render_value(
            scope, parameter, rate,
        )));
    }
    if get_private_value(scope, node, analyser::FFT_SIZE).is_some() {
        return dsp::Processor::Analyser;
    }
    dsp::Processor::Unsupported {
        generates_signal: false,
    }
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

pub fn publish_offline_observations<'s>(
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
