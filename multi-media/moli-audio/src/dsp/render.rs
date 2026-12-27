use super::{
    Biquad, BufferSource, Compressor, ConstantSource, Convolver, Delay, IirFilter, MAX_FFT_SIZE,
    Oscillator, Panner, Param, ScriptProcessor, ScriptProcessorBlock, WaveShaper,
    hrtf::Hrtf,
    oscillator::WaveTables,
    panner::{equal_power_gains, pan_channels},
};
use super::{
    biquad::BiquadState, buffer_source::BufferSourceState, iir::IirState,
    wave_shaper::WaveShaperState,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

pub(super) mod worklet;
use worklet::{Worklet, WorkletClock, WorkletRenderer, WorkletState};

const BLOCK: usize = 128;

// Rendering runs on the context owner. Bound both retained PCM and the
// amount of sample processing a single offline render can request.
pub const MAX_PCM_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_PCM_SAMPLES: usize = MAX_PCM_BYTES / SAMPLE_BYTES;
const MAX_SAMPLE_OPERATIONS: usize = 128 * 1024 * 1024;
const SAMPLE_BYTES: usize = size_of::<f32>();

#[derive(Clone, Copy)]
pub enum ChannelMode {
    Max,
    ClampedMax,
    Explicit,
}

pub struct Channels {
    pub count: usize,
    pub mode: ChannelMode,
    pub speakers: bool,
}

impl Channels {
    fn mix_width(&self, connected: usize) -> usize {
        match self.mode {
            ChannelMode::Max => connected,
            ChannelMode::ClampedMax => connected.min(self.count),
            ChannelMode::Explicit => self.count,
        }
    }
}

pub enum Processor {
    Silent,
    Oscillator(Box<Oscillator>),
    ConstantSource(Box<ConstantSource>),
    BufferSource(Box<BufferSource>),
    ChannelMerger(usize),
    ChannelSplitter,
    Biquad(Box<Biquad>),
    Iir(Box<IirFilter>),
    WaveShaper(Box<WaveShaper>),
    Convolver(Box<Convolver>),
    Compressor(Box<Compressor>),
    Delay(Box<Delay>),
    Gain(Box<Param>),
    StereoPanner(Box<Param>),
    Panner(Box<Panner>),
    Analyser,
    Worklet(Box<Worklet>),
    ScriptProcessor(Box<ScriptProcessor>),
    Destination,
    Unsupported,
}

impl Processor {
    fn outputs_mono_when_inactive(&self) -> bool {
        matches!(
            self,
            Self::Biquad(_)
                | Self::Iir(_)
                | Self::WaveShaper(_)
                | Self::Convolver(_)
                | Self::ChannelMerger(_)
                | Self::Gain(_)
                | Self::Panner(_)
        )
    }

    fn generates_signal(&self, frame: usize, active_until: usize) -> bool {
        match self {
            Self::Oscillator(_)
            | Self::ConstantSource(_)
            | Self::Worklet(_)
            | Self::ScriptProcessor(_) => true,
            Self::BufferSource(source) => source.generates_signal(),
            Self::Biquad(filter) => filter.state.channels.has_tail(),
            Self::Iir(filter) => filter.state.has_tail(),
            Self::WaveShaper(shaper) => shaper.generates_signal(),
            Self::Convolver(convolver) => convolver.has_tail(frame),
            Self::Panner(panner) => panner.has_tail(frame),
            Self::Compressor(_) => active_until > frame,
            Self::Delay(delay) => delay.has_tail(frame),
            _ => false,
        }
    }

    fn parameters(&self) -> &[Param] {
        match self {
            Self::Oscillator(node) => &node.parameters,
            Self::ConstantSource(node) => std::slice::from_ref(&node.offset),
            Self::BufferSource(node) => &node.parameters,
            Self::Biquad(node) => &node.parameters,
            Self::Compressor(node) => &node.parameters,
            Self::Delay(node) => std::slice::from_ref(&node.time),
            Self::Gain(param) | Self::StereoPanner(param) => std::slice::from_ref(param.as_ref()),
            Self::Panner(panner) => &panner.parameters,
            Self::Worklet(worklet) => &worklet.parameters,
            _ => &[],
        }
    }

    fn parameters_mut(&mut self) -> &mut [Param] {
        match self {
            Self::Oscillator(node) => &mut node.parameters,
            Self::ConstantSource(node) => std::slice::from_mut(&mut node.offset),
            Self::BufferSource(node) => &mut node.parameters,
            Self::Biquad(node) => &mut node.parameters,
            Self::Compressor(node) => &mut node.parameters,
            Self::Delay(node) => std::slice::from_mut(&mut node.time),
            Self::Gain(param) | Self::StereoPanner(param) => std::slice::from_mut(param.as_mut()),
            Self::Panner(panner) => &mut panner.parameters,
            Self::Worklet(worklet) => &mut worklet.parameters,
            _ => &mut [],
        }
    }
}

#[derive(Clone, Copy)]
pub struct InputConnection {
    pub source: usize,
    pub output: usize,
    pub input: usize,
}

pub struct Node {
    pub inputs: Vec<InputConnection>,
    pub channels: Channels,
    pub processor: Processor,
}

pub enum Observation {
    Waveform(Vec<f32>),
    OscillatorParameters([f32; 2]),
    ConstantSourceOffset(f32),
    BufferSource {
        parameters: Option<[f32; 2]>,
        ended_at: Option<usize>,
    },
    Gain(f32),
    DelayTime(f32),
    StereoPan(f32),
    PannerParameters([f32; 15]),
    BiquadParameters([f32; 4]),
    Compressor {
        reduction: f64,
        parameters: [f32; 5],
    },
    Worklet {
        parameters: Vec<f32>,
        state: WorkletState,
    },
    ScriptProcessor(ScriptProcessorBlock),
}

pub enum RenderError {
    Unsupported,
    Capacity,
}

pub struct Rendered {
    /// Rendering completes the last quantum even when the output buffer is trimmed.
    pub duration: f64,
    pub channels: Vec<Vec<u8>>,
    pub observations: Vec<(usize, Observation)>,
}

pub struct RenderFrames {
    output: usize,
    processing: usize,
    quantum: usize,
    capture_output: bool,
}

impl RenderFrames {
    pub fn new(output: usize, quantum: usize) -> Option<Self> {
        Some(Self {
            output,
            processing: output.checked_next_multiple_of(quantum)?,
            quantum,
            capture_output: true,
        })
    }

    pub fn processing_frames(&self) -> usize {
        self.processing
    }

    pub fn discard_output(processing: usize, quantum: usize) -> Option<Self> {
        Some(Self {
            output: 0,
            processing: processing.checked_next_multiple_of(quantum)?,
            quantum,
            capture_output: false,
        })
    }
}

#[derive(Clone)]
struct ChannelWidths {
    input: usize,
    output: Outputs,
}

#[derive(Clone, PartialEq, Eq)]
enum Outputs {
    Bus(usize),
    MonoPorts(usize),
    FixedPorts(Arc<[Range<usize>]>),
}

impl Outputs {
    fn channel_count(&self) -> usize {
        match self {
            Self::Bus(count) | Self::MonoPorts(count) => *count,
            Self::FixedPorts(ports) => ports.last().map_or(0, |port| port.end),
        }
    }

    fn port(&self, index: usize) -> Range<usize> {
        match self {
            Self::Bus(count) => 0..*count,
            Self::MonoPorts(_) => index..index + 1,
            Self::FixedPorts(ports) => ports.get(index).cloned().unwrap_or(0..0),
        }
    }
}

impl Node {
    fn dependencies(&self, feedback: bool) -> impl Iterator<Item = usize> {
        self.inputs
            .iter()
            .filter(move |_| !feedback)
            .map(|connection| connection.source)
            .chain(
                self.processor
                    .parameters()
                    .iter()
                    .flat_map(|param| param.inputs.iter().map(|input| input.source)),
            )
    }

    fn channel_widths(&self, input_width: usize) -> ChannelWidths {
        let input = match self.processor {
            Processor::Oscillator(_)
            | Processor::ConstantSource(_)
            | Processor::BufferSource(_)
            | Processor::Silent => 1,
            _ => self.channels.mix_width(input_width),
        };
        let output = match &self.processor {
            Processor::BufferSource(source) => Outputs::Bus(source.channel_count()),
            Processor::ChannelMerger(ports) => Outputs::Bus(*ports),
            Processor::ChannelSplitter => Outputs::MonoPorts(input),
            Processor::Compressor(_) | Processor::StereoPanner(_) | Processor::Panner(_) => {
                Outputs::Bus(2)
            }
            Processor::Biquad(filter) => Outputs::Bus(input.max(filter.state.channels.width())),
            Processor::Iir(filter) => Outputs::Bus(input.max(filter.state.width())),
            Processor::WaveShaper(shaper) => Outputs::Bus(input.max(shaper.tail_width())),
            Processor::Convolver(convolver) => Outputs::Bus(convolver.output_width(input)),
            Processor::Delay(delay) => Outputs::Bus(input.max(delay.history_width())),
            Processor::Worklet(worklet) => worklet.output_widths(input),
            Processor::ScriptProcessor(processor) => Outputs::Bus(processor.output_channels),
            _ => Outputs::Bus(input),
        };
        ChannelWidths { input, output }
    }

    fn connected_width(&self, widths: &[ChannelWidths]) -> usize {
        self.inputs
            .iter()
            .map(|connection| {
                widths[connection.source]
                    .output
                    .port(connection.output)
                    .len()
            })
            .max()
            .unwrap_or(1)
    }

    fn input_is_active(&self, active_until: &[usize], start: usize) -> bool {
        self.inputs
            .iter()
            .any(|connection| active_until[connection.source] > start)
    }
}

struct Prepared {
    active: Vec<bool>,
    widths: Vec<ChannelWidths>,
    silent_input_widths: Vec<usize>,
    feedback_channels: usize,
    block_size: usize,
    work: usize,
}

pub fn render(
    nodes: Vec<Node>,
    destination: usize,
    frames: RenderFrames,
    rate: f64,
) -> Result<Rendered, RenderError> {
    let end = frames.processing;
    let mut renderer = RenderSession::new(frames, rate);
    let observations = renderer.render_until(nodes, destination, end, &[])?;
    Ok(Rendered {
        duration: end as f64 / rate,
        channels: renderer.channels,
        observations,
    })
}

enum NodeState {
    Oscillator(f64),
    BufferSource(BufferSourceState),
    Biquad {
        state: BiquadState,
        end: usize,
    },
    Iir {
        state: IirState,
        end: usize,
    },
    WaveShaper {
        state: WaveShaperState,
        end: usize,
    },
    Convolver {
        processor: Box<Convolver>,
        end: usize,
    },
    Hrtf(Box<Hrtf>),
    Compressor {
        processor: Box<Compressor>,
        end: usize,
        active_until: usize,
    },
    Delay(Box<Delay>),
    Analyser {
        end: usize,
        samples: Vec<f32>,
    },
    Worklet(WorkletState),
    ScriptProcessor {
        processor: Box<ScriptProcessor>,
        end: usize,
    },
}

impl NodeState {
    fn retained_samples(&self, rate: f64) -> usize {
        match self {
            Self::Biquad { state, .. } => state.channels.retained_samples(),
            Self::Iir { state, .. } => state.retained_samples(),
            Self::WaveShaper { state, .. } => state.storage_samples(0),
            Self::Convolver { processor, .. } => processor.retained_samples(),
            Self::Hrtf(hrtf) => hrtf.retained_samples(),
            Self::Compressor { .. } => 2 * Compressor::delay_frames(rate),
            Self::Delay(delay) => delay.retained_samples(),
            Self::Analyser { samples, .. } => samples.len(),
            Self::ScriptProcessor { processor, .. } => processor.storage_samples(0),
            _ => 0,
        }
    }
}

pub struct RenderSession {
    frames: RenderFrames,
    chunk_start: usize,
    processing_limit: usize,
    rate: f64,
    frame: usize,
    channels: Vec<Vec<u8>>,
    states: HashMap<u32, NodeState>,
    remaining_work: usize,
    wave_tables: WaveTables,
}

impl RenderSession {
    pub fn new(frames: RenderFrames, rate: f64) -> Self {
        Self {
            processing_limit: frames.processing,
            frames,
            chunk_start: 0,
            rate,
            frame: 0,
            channels: Vec::new(),
            states: HashMap::new(),
            remaining_work: MAX_SAMPLE_OPERATIONS,
            wave_tables: WaveTables::new(rate),
        }
    }

    pub fn streaming(frame: usize, quantum: usize, rate: f64) -> Self {
        let frames = RenderFrames::new(0, quantum).expect("Valid audio quantum");
        assert!(frame.is_multiple_of(quantum));
        let mut session = Self::new(frames, rate);
        session.frame = frame;
        session.chunk_start = frame;
        session.processing_limit = frame;
        session
    }

    pub fn retain_nodes(&mut self, live: &HashSet<u32>) {
        self.states.retain(|id, _| live.contains(id));
    }

    pub fn frame(&self) -> usize {
        self.frame
    }

    pub fn script_processor_boundary(&self, id: u32, buffer_size: usize) -> usize {
        let frames = match self.states.get(&id) {
            Some(NodeState::ScriptProcessor { processor, end }) if *end == self.frame => {
                processor.frames_until_callback()
            }
            _ => buffer_size,
        };
        self.frame.saturating_add(frames)
    }

    pub fn set_script_processor_output(&mut self, id: u32, channels: Arc<[Block]>) {
        if let Some(NodeState::ScriptProcessor { processor, .. }) = self.states.get_mut(&id) {
            processor.set_output(channels);
        }
    }

    pub fn take_channels(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.channels)
    }

    pub fn start_chunk(&mut self, frames: RenderFrames, processing_limit: usize) -> Option<usize> {
        assert!(
            self.channels.is_empty() && self.frame == self.chunk_start + self.frames.processing
        );
        let end = self.frame.checked_add(frames.processing)?;
        if end > processing_limit {
            return None;
        }
        self.processing_limit = processing_limit;
        self.chunk_start = self.frame;
        self.frames = frames;
        self.remaining_work = MAX_SAMPLE_OPERATIONS;
        Some(end)
    }

    pub fn render_until(
        &mut self,
        nodes: Vec<Node>,
        destination: usize,
        end: usize,
        node_ids: &[u32],
    ) -> Result<Vec<(usize, Observation)>, RenderError> {
        self.render_until_with_worklets(nodes, destination, end, node_ids, None)
    }

    pub fn render_until_with_worklets(
        &mut self,
        mut nodes: Vec<Node>,
        destination: usize,
        end: usize,
        node_ids: &[u32],
        mut worklets: Option<&mut dyn WorkletRenderer>,
    ) -> Result<Vec<(usize, Observation)>, RenderError> {
        let has_worklets = nodes
            .iter()
            .any(|node| matches!(node.processor, Processor::Worklet(_)));
        if has_worklets && worklets.is_none() {
            return Err(RenderError::Unsupported);
        }
        let start = self.frame;
        assert!(
            start <= end
                && end <= self.chunk_start + self.frames.processing
                && end.is_multiple_of(self.frames.quantum)
        );
        assert!(
            node_ids.len() == nodes.len()
                || (start == 0 && end == self.processing_limit && node_ids.is_empty())
        );
        let mut active_until = vec![0; nodes.len()];
        let mut prior_history = HashMap::new();
        for (index, &id) in node_ids.iter().enumerate() {
            let Some(state) = self.states.remove(&id) else {
                continue;
            };
            match (&mut nodes[index].processor, state) {
                (Processor::Oscillator(oscillator), NodeState::Oscillator(phase)) => {
                    oscillator.phase = phase;
                }
                (Processor::BufferSource(source), NodeState::BufferSource(state)) => {
                    source.restore_state(state);
                }
                (Processor::Biquad(filter), NodeState::Biquad { state, end }) if end == start => {
                    filter.state.restore(state);
                }
                (Processor::Iir(filter), NodeState::Iir { state, end }) if end == start => {
                    filter.state = state;
                }
                (Processor::WaveShaper(shaper), NodeState::WaveShaper { state, end })
                    if end == start =>
                {
                    shaper.restore(state);
                }
                (Processor::Convolver(convolver), NodeState::Convolver { processor, end })
                    if end == start && convolver.same_impulse(&processor) =>
                {
                    *convolver = processor;
                }
                (Processor::Panner(panner), NodeState::Hrtf(hrtf))
                    if panner.hrtf.is_some() && hrtf.has_tail(start) =>
                {
                    panner.hrtf = Some(hrtf);
                }
                (
                    Processor::Compressor(compressor),
                    NodeState::Compressor {
                        processor: mut previous,
                        end,
                        active_until: until,
                    },
                ) if end == start => {
                    std::mem::swap(&mut previous.parameters, &mut compressor.parameters);
                    *compressor = previous;
                    active_until[index] = until;
                }
                (Processor::Delay(delay), NodeState::Delay(mut previous)) => {
                    std::mem::swap(&mut previous.time, &mut delay.time);
                    *delay = previous;
                }
                (Processor::Analyser, NodeState::Analyser { end, samples }) => {
                    prior_history.insert(index, (end, samples));
                }
                (Processor::Worklet(worklet), NodeState::Worklet(state)) => {
                    worklet.state = state;
                }
                (
                    Processor::ScriptProcessor(processor),
                    NodeState::ScriptProcessor {
                        processor: previous,
                        end,
                    },
                ) if end == start => {
                    *processor = previous;
                }
                _ => {}
            }
        }
        let signals: Vec<_> = nodes
            .iter()
            .zip(&active_until)
            .map(|(node, &until)| node.processor.generates_signal(start, until))
            .collect();
        let plan = GraphPlan::new(&nodes, &signals)?;
        let output_samples = self
            .frames
            .output
            .saturating_mul(nodes[destination].channels.count);
        let retained_samples = self
            .states
            .values()
            .fold(output_samples, |sum, state| {
                sum.saturating_add(state.retained_samples(self.rate))
            })
            .saturating_add(
                prior_history
                    .values()
                    .map(|(_, samples)| samples.len())
                    .sum::<usize>(),
            );
        let progress = Progress {
            range: start..end,
            retained_samples,
            remaining_work: self.remaining_work,
            signals: &signals,
        };
        let wave_tables = &mut self.wave_tables;
        wave_tables.reset_custom();
        let frames = &self.frames;
        let rate = self.rate;
        let Prepared {
            active,
            mut widths,
            silent_input_widths,
            feedback_channels,
            block_size,
            work,
        } = prepare(
            &mut nodes,
            &plan,
            &progress,
            frames,
            self.processing_limit,
            rate,
            wave_tables,
        )?;
        let mut remaining_work = self.remaining_work - work;
        for (node, &active) in nodes.iter_mut().zip(&active) {
            if !active {
                continue;
            }
            match &mut node.processor {
                Processor::Convolver(convolver) => {
                    convolver.prepare(self.processing_limit, rate, &mut remaining_work)?;
                }
                Processor::Panner(panner) => {
                    if let Some(hrtf) = &mut panner.hrtf {
                        hrtf.prepare(frames.quantum);
                    }
                }
                _ => {}
            }
        }
        if self.channels.is_empty() && frames.capture_output {
            let byte_length = frames.output * SAMPLE_BYTES;
            let output_channel_count = widths[destination].output.channel_count();
            let mut channels = Vec::with_capacity(output_channel_count);
            for _ in 0..output_channel_count {
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(byte_length)
                    .map_err(|_| RenderError::Capacity)?;
                bytes.resize(byte_length, 0);
                channels.push(bytes);
            }
            self.channels = channels;
        }
        let channels = &mut self.channels;
        let order: Vec<_> = plan.order.into_iter().filter(|&id| active[id]).collect();
        let feedback: Vec<_> = order
            .iter()
            .copied()
            .filter(|&id| plan.feedback[id])
            .collect();
        let track_activity = has_worklets
            || nodes.iter().any(|node| {
                node.processor.outputs_mono_when_inactive()
                    || matches!(
                        node.processor,
                        Processor::Delay(_)
                            | Processor::Compressor(_)
                            | Processor::ScriptProcessor(_)
                    )
            });
        let dynamic_channels = track_activity || nodes.iter().any(|node| {
        matches!(&node.processor, Processor::BufferSource(source) if source.channel_count() > 1)
    });
        let compressor_delay = Compressor::delay_frames(rate);
        let mut buffers: Vec<Vec<Block>> = active
            .iter()
            .zip(&widths)
            .map(|(&active, width)| {
                let channels = if active {
                    width.output.channel_count()
                } else {
                    0
                };
                (0..channels).map(|_| vec![0.0; block_size]).collect()
            })
            .collect();
        let mut feedback_input: Vec<_> = (0..feedback_channels)
            .map(|_| vec![0.0; block_size])
            .collect();
        let mut mono = if order
            .iter()
            .any(|&id| matches!(nodes[id].processor, Processor::Analyser))
        {
            vec![0.0; block_size]
        } else {
            Vec::new()
        };
        let history_length = end.min(MAX_FFT_SIZE);
        let history_start = end - history_length;
        let mut history: Vec<_> = nodes
            .iter()
            .enumerate()
            .map(|(id, node)| {
                let previous = prior_history.remove(&id);
                if matches!(node.processor, Processor::Analyser)
                    && (active[id] || previous.is_some())
                {
                    let mut samples = vec![0.0; history_length];
                    if let Some((previous_end, previous)) = previous {
                        let previous_start = previous_end - previous.len();
                        let first = history_start.max(previous_start);
                        if first < previous_end {
                            samples[first - history_start..previous_end - history_start]
                                .copy_from_slice(&previous[first - previous_start..]);
                        }
                    }
                    samples
                } else {
                    Vec::new()
                }
            })
            .collect();

        let mut start = start;
        while start < end && !order.is_empty() {
            let quantum = frames.quantum;
            let quantum_offset = start % quantum;
            let block_length = block_size.min(quantum - quantum_offset);
            let end = start + block_length;
            for &id in &order {
                let node = &mut nodes[id];
                let merger = matches!(node.processor, Processor::ChannelMerger(_));
                let silence_when_inactive = node.processor.outputs_mono_when_inactive();
                for param in node.processor.parameters_mut() {
                    let count = param.modulation_frames(block_length, quantum_offset);
                    if param.inputs.is_empty() || count == 0 {
                        continue;
                    }
                    let (inputs, mono) = param.modulation_buffer(start, count);
                    mono.fill(0.0);
                    for input in inputs {
                        let channels = widths[input.source].output.port(input.output);
                        mix(
                            &buffers[input.source][channels],
                            std::slice::from_mut(mono),
                            count,
                            true,
                        );
                    }
                }
                if plan.feedback[id] {
                    let Processor::Delay(delay) = &mut node.processor else {
                        unreachable!("Only delays break feedback cycles");
                    };
                    let (channels, playing) =
                        delay.read(start, &mut buffers[id], rate, node.channels.speakers);
                    widths[id].output = Outputs::Bus(channels);
                    active_until[id] = if playing { end } else { start };
                    continue;
                }
                if let Processor::Worklet(worklet) = &mut node.processor {
                    for param in &mut worklet.parameters {
                        param.begin_quantum(start);
                    }
                    let inputs = worklet_inputs(
                        worklet.input_count,
                        &node.channels,
                        &node.inputs,
                        &widths,
                        &buffers,
                        &active_until,
                        start..end,
                    );
                    widths[id].output = worklet.output_widths(
                        node.channels
                            .mix_width(inputs.first().map_or(1, |input| input.len().max(1))),
                    );
                    let output = &mut buffers[id][..widths[id].output.channel_count()];
                    for channel in &mut *output {
                        channel.fill(0.0);
                    }
                    if worklet.state != WorkletState::Failed
                        && (worklet.state == WorkletState::ActiveSource
                            || inputs.iter().any(|port| !port.is_empty()))
                        && worklet.process(
                            worklets.as_deref_mut().expect("Worklet render backend"),
                            WorkletClock {
                                frame: start,
                                sample_rate: rate,
                            },
                            block_length,
                            inputs,
                            &widths[id].output,
                            output,
                        )
                    {
                        active_until[id] = end;
                    }
                    continue;
                }
                if let Processor::ScriptProcessor(processor) = &mut node.processor {
                    let inputs = worklet_inputs(
                        1,
                        &node.channels,
                        &node.inputs,
                        &widths,
                        &buffers,
                        &active_until,
                        start..end,
                    );
                    if let Some(block) =
                        processor.render(end, block_length, &inputs[0], &mut buffers[id])
                    {
                        processor.completed = Some(block);
                    }
                    active_until[id] = end;
                    continue;
                }
                let input_active = track_activity && node.input_is_active(&active_until, start);
                if quantum_offset == 0 {
                    let quantum_end = start + quantum;
                    let processing = match &mut node.processor {
                        Processor::BufferSource(source) => {
                            let playing = source.begin_quantum(start, quantum_end);
                            if playing {
                                // Bus clearing and mixing are already budgeted for the entire
                                // render. Only playing quanta need sample interpolation.
                                let work = quantum.saturating_mul(5 * source.channel_count());
                                remaining_work = remaining_work
                                    .checked_sub(work)
                                    .ok_or(RenderError::Capacity)?;
                            }
                            widths[id].output =
                                Outputs::Bus(if playing { source.channel_count() } else { 1 });
                            playing
                        }
                        Processor::Oscillator(oscillator) => {
                            oscillator.begin_quantum(start);
                            oscillator.is_playing(start, quantum_end)
                        }
                        Processor::ConstantSource(source) => {
                            source.begin_quantum(start);
                            source.is_playing(start, quantum_end)
                        }
                        Processor::Biquad(filter) => {
                            filter.begin_quantum(start);
                            input_active || filter.state.channels.has_tail()
                        }
                        Processor::Iir(filter) => input_active || filter.state.has_tail(),
                        Processor::WaveShaper(shaper) => input_active || shaper.generates_signal(),
                        Processor::Convolver(convolver) => {
                            input_active || convolver.has_tail(start)
                        }
                        Processor::Compressor(compressor) => {
                            compressor.begin_quantum(start);
                            if input_active {
                                active_until[id] = quantum_end.saturating_add(compressor_delay);
                            }
                            active_until[id] > start
                        }
                        Processor::Gain(param) | Processor::StereoPanner(param) => {
                            param.begin_quantum(start);
                            input_active
                        }
                        Processor::Panner(panner) => {
                            panner.begin_quantum(start, quantum_end, input_active)
                        }
                        _ => input_active,
                    };
                    if track_activity && processing {
                        active_until[id] = active_until[id].max(quantum_end);
                    }
                    if dynamic_channels && !matches!(node.processor, Processor::BufferSource(_)) {
                        let input_width =
                            node.connected_width(&widths).max(silent_input_widths[id]);
                        widths[id] = node.channel_widths(input_width);
                        let input_channels = if input_active { widths[id].input } else { 0 };
                        let filter_width = match &mut node.processor {
                            Processor::Biquad(filter) => Some(
                                filter
                                    .state
                                    .channels
                                    .set_input_channels(input_channels, node.channels.speakers),
                            ),
                            Processor::Iir(filter) => Some(
                                filter
                                    .state
                                    .set_input_channels(input_channels, node.channels.speakers),
                            ),
                            Processor::Convolver(convolver) => {
                                // Inactive inputs contribute silence even while the convolution
                                // tail continues with its own channel configuration.
                                widths[id].input = input_channels.max(1);
                                Some(convolver.begin_quantum(start, quantum_end, input_channels))
                            }
                            _ => None,
                        };
                        if let Some(width) = filter_width {
                            widths[id].output = Outputs::Bus(width);
                        }
                        if silence_when_inactive && !processing {
                            widths[id].output = Outputs::Bus(1);
                        }
                    }
                }
                let input_width = widths[id].input;
                let output_width = widths[id].output.channel_count();
                for channel in &mut buffers[id][..output_width] {
                    channel[..block_length].fill(0.0);
                }
                if silence_when_inactive && active_until[id] <= start {
                    continue;
                }
                for connection in &node.inputs {
                    let [source, target] = buffers
                        .get_disjoint_mut([connection.source, id])
                        .expect("active nodes must form a directed acyclic graph");
                    let source_channels = widths[connection.source].output.port(connection.output);
                    let target_channels = if merger {
                        connection.input..connection.input + 1
                    } else {
                        0..input_width
                    };
                    mix(
                        &source[source_channels],
                        &mut target[target_channels],
                        block_length,
                        node.channels.speakers,
                    );
                }
                if let Processor::Delay(delay) = &mut node.processor {
                    delay.write(start, &buffers[id][..input_width], input_active);
                    let (channels, playing) =
                        delay.read(start, &mut buffers[id], rate, node.channels.speakers);
                    widths[id].output = Outputs::Bus(channels);
                    active_until[id] = if playing { end } else { start };
                    continue;
                }
                let buffer = &mut buffers[id][..output_width];
                match &mut node.processor {
                    Processor::Oscillator(oscillator) => {
                        oscillator.render(
                            start,
                            &mut buffer[0][..block_length],
                            wave_tables,
                            &mut remaining_work,
                        )?;
                    }
                    Processor::ConstantSource(source) => {
                        source.render(start, &mut buffer[0][..block_length]);
                    }
                    Processor::BufferSource(source) => source.render(start, block_length, buffer),
                    Processor::Biquad(filter) => {
                        filter.render(start, end, rate, node.channels.speakers, buffer);
                    }
                    Processor::Iir(filter) => {
                        filter.render(block_length, node.channels.speakers, buffer);
                    }
                    Processor::WaveShaper(shaper) => {
                        shaper.render(block_length, input_width, buffer)
                    }
                    Processor::Convolver(convolver) => convolver.render(
                        start,
                        end,
                        if input_active { input_width } else { 0 },
                        node.channels.speakers,
                        buffer,
                        &mut remaining_work,
                    )?,
                    Processor::Compressor(compressor) => {
                        if let (1, [left, right]) = (input_width, &mut *buffer) {
                            right[..block_length].copy_from_slice(&left[..block_length]);
                        }
                        compressor.render(block_length, buffer, rate);
                    }
                    Processor::Gain(gain) => apply_gain(gain, start, end, buffer),
                    Processor::StereoPanner(pan) => {
                        apply_stereo_pan(pan, start, end, input_width, buffer)
                    }
                    Processor::Panner(panner) => panner.render(
                        start,
                        end,
                        if input_active { input_width } else { 0 },
                        buffer,
                        &mut remaining_work,
                    )?,
                    Processor::Analyser if end > history_start => {
                        mono.fill(0.0);
                        mix(buffer, std::slice::from_mut(&mut mono), block_length, true);
                        let first = history_start.max(start);
                        history[id][first - history_start..end - history_start]
                            .copy_from_slice(&mono[first - start..block_length]);
                    }
                    Processor::Destination if start < self.chunk_start + frames.output => {
                        let output_end = end.min(self.chunk_start + frames.output);
                        let first = (start - self.chunk_start) * SAMPLE_BYTES;
                        let last = (output_end - self.chunk_start) * SAMPLE_BYTES;
                        for (output, samples) in channels.iter_mut().zip(buffer) {
                            let (output, _) = output[first..last].as_chunks_mut::<SAMPLE_BYTES>();
                            for (bytes, sample) in output.iter_mut().zip(samples) {
                                *bytes = sample.to_ne_bytes();
                            }
                        }
                    }
                    _ => {}
                }
            }
            // A feedback delay reads the preceding quanta before the graph renders,
            // then receives its inputs once all outputs for this quantum are available.
            for &id in &feedback {
                let node = &mut nodes[id];
                let width = node.connected_width(&widths).max(silent_input_widths[id]);
                let input = &mut feedback_input[..node.channel_widths(width).input];
                let input_active = node.input_is_active(&active_until, start);
                for channel in &mut *input {
                    channel.fill(0.0);
                }
                for connection in &node.inputs {
                    let channels = widths[connection.source].output.port(connection.output);
                    mix(
                        &buffers[connection.source][channels],
                        input,
                        quantum,
                        node.channels.speakers,
                    );
                }
                let Processor::Delay(delay) = &mut node.processor else {
                    unreachable!("Only delays break feedback cycles");
                };
                delay.write(start, input, input_active);
            }
            if has_worklets
                && let Some(renderer) = worklets.as_deref_mut()
                && !renderer.finish_quantum(WorkletClock {
                    frame: end,
                    sample_rate: rate,
                })
            {
                return Err(RenderError::Unsupported);
            }
            start = end;
        }

        let last_quantum = end.saturating_sub(frames.quantum);
        let mut observations = Vec::new();
        for (id, (node, samples)) in nodes.iter_mut().zip(&mut history).enumerate() {
            let observation = match &mut node.processor {
                Processor::Analyser if !samples.is_empty() => {
                    let waveform = if end < self.processing_limit {
                        samples.clone()
                    } else {
                        std::mem::take(samples)
                    };
                    Some(Observation::Waveform(waveform))
                }
                Processor::Oscillator(oscillator) if active[id] => Some(
                    Observation::OscillatorParameters(oscillator.parameter_values()),
                ),
                Processor::ConstantSource(source) if active[id] => {
                    Some(Observation::ConstantSourceOffset(source.offset()))
                }
                Processor::BufferSource(source) => Some(Observation::BufferSource {
                    parameters: active[id].then(|| source.parameter_values()),
                    ended_at: source.ended_at(end),
                }),
                Processor::Gain(gain) => {
                    if !active[id] && end != self.frame {
                        gain.begin_quantum(last_quantum);
                    }
                    Some(Observation::Gain(gain.current_value()))
                }
                Processor::Delay(delay) => {
                    if !active[id] && end != self.frame {
                        delay.time.begin_quantum(last_quantum);
                    }
                    Some(Observation::DelayTime(delay.time.current_value()))
                }
                Processor::StereoPanner(pan) => {
                    if !active[id] && end != self.frame {
                        pan.begin_quantum(last_quantum);
                    }
                    Some(Observation::StereoPan(pan.current_value()))
                }
                Processor::Panner(panner) => {
                    if !active[id] && end != self.frame {
                        panner.begin_quantum(last_quantum, end, false);
                    }
                    Some(Observation::PannerParameters(panner.parameter_values()))
                }
                Processor::Biquad(filter) => {
                    if !active[id] && end != self.frame {
                        filter.begin_quantum(last_quantum);
                    }
                    Some(Observation::BiquadParameters(filter.parameter_values()))
                }
                Processor::Compressor(compressor) if active[id] => Some(Observation::Compressor {
                    reduction: compressor.reduction(),
                    parameters: compressor.parameter_values(),
                }),
                Processor::Worklet(worklet) => {
                    if !active[id] && end != self.frame {
                        for param in &mut worklet.parameters {
                            param.begin_quantum(last_quantum);
                        }
                    }
                    Some(Observation::Worklet {
                        parameters: worklet
                            .parameters
                            .iter()
                            .map(Param::current_value)
                            .collect(),
                        state: worklet.state,
                    })
                }
                Processor::ScriptProcessor(processor) => {
                    processor.completed.take().map(Observation::ScriptProcessor)
                }
                _ => None,
            };
            if let Some(observation) = observation {
                observations.push((id, observation));
            }
        }

        self.frame = end;
        self.remaining_work = remaining_work;
        if end == self.processing_limit {
            self.states.clear();
            return Ok(observations);
        }
        for (index, ((node, samples), &id)) in
            nodes.into_iter().zip(history).zip(node_ids).enumerate()
        {
            let state = match node.processor {
                Processor::Oscillator(oscillator) => Some(NodeState::Oscillator(oscillator.phase)),
                Processor::BufferSource(source) => {
                    source.save_state(end).map(NodeState::BufferSource)
                }
                Processor::Biquad(filter) if filter.state.channels.has_tail() => {
                    Some(NodeState::Biquad {
                        state: filter.state,
                        end,
                    })
                }
                Processor::Iir(filter) if filter.state.has_tail() => Some(NodeState::Iir {
                    state: filter.state,
                    end,
                }),
                Processor::WaveShaper(shaper) if shaper.tail_width() != 0 => {
                    Some(NodeState::WaveShaper {
                        state: shaper.state,
                        end,
                    })
                }
                Processor::Convolver(convolver) if convolver.retained_samples() != 0 => {
                    Some(NodeState::Convolver {
                        processor: convolver,
                        end,
                    })
                }
                Processor::Panner(panner) => panner
                    .hrtf
                    .filter(|hrtf| hrtf.has_tail(end))
                    .map(NodeState::Hrtf),
                Processor::Compressor(compressor) if active[index] => Some(NodeState::Compressor {
                    processor: compressor,
                    end,
                    active_until: active_until[index],
                }),
                Processor::Delay(delay) if delay.history_width() != 0 => {
                    Some(NodeState::Delay(delay))
                }
                Processor::Analyser if !samples.is_empty() => {
                    Some(NodeState::Analyser { end, samples })
                }
                Processor::Worklet(worklet) => Some(NodeState::Worklet(worklet.state)),
                Processor::ScriptProcessor(processor) if active[index] => {
                    Some(NodeState::ScriptProcessor { processor, end })
                }
                _ => None,
            };
            if let Some(state) = state {
                self.states.insert(id, state);
            }
        }
        Ok(observations)
    }
}

struct Progress<'a> {
    range: Range<usize>,
    retained_samples: usize,
    remaining_work: usize,
    signals: &'a [bool],
}

fn prepare(
    nodes: &mut [Node],
    plan: &GraphPlan,
    progress: &Progress<'_>,
    frames: &RenderFrames,
    processing_limit: usize,
    rate: f64,
    wave_tables: &mut WaveTables,
) -> Result<Prepared, RenderError> {
    let (active, widths) = prepare_channels(nodes, plan, progress.signals);
    // Delays negotiate their output width across all samples of a quantum.
    // Other graphs can keep using bounded blocks for large render-size hints.
    let block_size = if nodes.iter().zip(&active).any(|(node, &active)| {
        active
            && (matches!(node.processor, Processor::Delay(_) | Processor::Worklet(_))
                || matches!(&node.processor, Processor::Panner(panner) if panner.hrtf.is_some()))
    }) {
        frames.quantum
    } else {
        BLOCK.min(frames.quantum)
    };
    let mut silent_input_widths = vec![1; nodes.len()];
    let mut storage_samples = progress.retained_samples;
    let mut work_per_frame = 0usize;
    let mut modulation_operations = 0usize;
    let mut feedback_channels = 0usize;
    let mut analysing = false;
    for &id in &plan.order {
        let node = &mut nodes[id];
        let input = widths[id].input;
        let output = &widths[id].output;
        // Connected silence still affects mixing format. Prune those edges
        // once widths have been negotiated, so only budgeted edges are mixed.
        node.inputs.retain(|connection| {
            if !active[connection.source] {
                let width = widths[connection.source]
                    .output
                    .port(connection.output)
                    .len();
                silent_input_widths[id] = silent_input_widths[id].max(width);
            }
            active[connection.source]
        });
        if !active[id] {
            let retained = match &node.processor {
                Processor::Delay(delay) => delay.retained_samples(),
                Processor::Biquad(filter) => filter.state.channels.retained_samples(),
                Processor::Iir(filter) => filter.state.retained_samples(),
                Processor::WaveShaper(shaper) => shaper.storage_samples(0),
                Processor::Convolver(convolver) => convolver.storage_samples(0),
                Processor::Panner(panner) => panner
                    .hrtf
                    .as_ref()
                    .map_or(0, |hrtf| hrtf.retained_samples()),
                _ => 0,
            };
            storage_samples = storage_samples.saturating_add(retained);
            continue;
        }
        let output = output.channel_count();
        storage_samples = storage_samples.saturating_add(output.saturating_mul(block_size));
        if matches!(node.processor, Processor::StereoPanner(_)) {
            work_per_frame = work_per_frame.saturating_add(3 * output);
        }
        let retained = match &node.processor {
            Processor::Analyser => {
                analysing = true;
                progress.range.end.min(MAX_FFT_SIZE)
            }
            Processor::Compressor(_) => output * Compressor::delay_frames(rate),
            Processor::Biquad(filter) => filter.state.channels.storage_samples(output),
            Processor::Iir(filter) => filter.state.storage_samples(output),
            Processor::WaveShaper(shaper) => shaper.storage_samples(output),
            Processor::Convolver(convolver) => convolver.storage_samples(processing_limit),
            Processor::Panner(panner) => panner
                .hrtf
                .as_ref()
                .map_or(0, |hrtf| hrtf.storage_samples(frames.quantum)),
            Processor::Delay(delay) => {
                if plan.feedback[id] {
                    feedback_channels = feedback_channels.max(input);
                }
                delay.storage_samples(
                    output,
                    progress.range.end,
                    frames.quantum,
                    rate,
                    plan.feedback[id],
                )
            }
            Processor::BufferSource(source) => source.sample_count(),
            Processor::Worklet(worklet) => worklet
                .storage_samples(node.inputs.len(), input, block_size)
                .saturating_add(output.saturating_mul(block_size)),
            Processor::ScriptProcessor(processor) => processor.storage_samples(block_size),
            Processor::Oscillator(oscillator) => {
                wave_tables.reserve(oscillator.waveform());
                0
            }
            _ => 0,
        };
        storage_samples = storage_samples.saturating_add(retained);
        work_per_frame = work_per_frame
            .saturating_add(output)
            .saturating_add(input.saturating_mul(node.inputs.len()));
        if matches!(node.processor, Processor::Gain(_) | Processor::Delay(_)) {
            work_per_frame = work_per_frame.saturating_add(output);
        }
        let filter_work = match &node.processor {
            Processor::Biquad(_) => 32 + 10 * output,
            Processor::Iir(filter) => filter.work_per_channel().saturating_mul(output),
            Processor::WaveShaper(shaper) => shaper.work_per_channel().saturating_mul(output),
            Processor::Convolver(_) => 2,
            Processor::Oscillator(oscillator) => oscillator.additional_work_per_frame(),
            Processor::Panner(panner) => panner.parameters.len() + 16,
            Processor::Worklet(worklet) => worklet
                .storage_samples(node.inputs.len(), input, block_size)
                .div_ceil(block_size),
            Processor::ScriptProcessor(_) => input.saturating_add(output),
            _ => 0,
        };
        work_per_frame = work_per_frame.saturating_add(filter_work);
        for param in node.processor.parameters_mut() {
            param.inputs.retain(|input| active[input.source]);
            if param.inputs.is_empty() {
                continue;
            }
            storage_samples =
                storage_samples.saturating_add(param.modulation_frames(block_size, 0));
            let operations = param.inputs.iter().fold(1usize, |total, input| {
                total.saturating_add(widths[input.source].output.port(input.output).len())
            });
            let samples = param.modulation_frames(frames.quantum, 0)
                * (progress.range.len() / frames.quantum);
            modulation_operations =
                modulation_operations.saturating_add(samples.saturating_mul(operations));
        }
    }
    storage_samples = storage_samples
        .saturating_add(wave_tables.max_samples())
        .saturating_add((feedback_channels + usize::from(analysing)).saturating_mul(block_size));
    let work = progress
        .range
        .len()
        .saturating_mul(work_per_frame)
        .saturating_add(modulation_operations);
    if storage_samples > MAX_PCM_SAMPLES || work > progress.remaining_work {
        return Err(RenderError::Capacity);
    }
    for (id, node) in nodes.iter_mut().enumerate() {
        if active[id]
            && let Processor::Delay(delay) = &mut node.processor
        {
            delay.prepare(
                widths[id].input,
                progress.range.end,
                frames.quantum,
                rate,
                plan.feedback[id],
            );
        }
    }
    Ok(Prepared {
        active,
        widths,
        silent_input_widths,
        feedback_channels,
        block_size,
        work,
    })
}

fn worklet_inputs(
    port_count: usize,
    channels: &Channels,
    connections: &[InputConnection],
    widths: &[ChannelWidths],
    buffers: &[Vec<Block>],
    active_until: &[usize],
    frames: Range<usize>,
) -> Vec<Vec<Block>> {
    let active = || {
        connections
            .iter()
            .filter(|c| active_until[c.source] > frames.start)
    };
    let mut counts = vec![0; port_count];
    for connection in active() {
        let source = widths[connection.source].output.port(connection.output);
        counts[connection.input] = counts[connection.input].max(source.len());
    }
    let mut inputs = counts
        .into_iter()
        .map(|count| {
            let count = if count == 0 {
                0
            } else {
                channels.mix_width(count)
            };
            (0..count).map(|_| vec![0.0; frames.len()]).collect()
        })
        .collect::<Vec<Vec<Block>>>();
    for connection in active() {
        let source = widths[connection.source].output.port(connection.output);
        mix(
            &buffers[connection.source][source],
            &mut inputs[connection.input],
            frames.len(),
            channels.speakers,
        );
    }
    inputs
}

fn prepare_channels(
    nodes: &[Node],
    plan: &GraphPlan,
    signals: &[bool],
) -> (Vec<bool>, Vec<ChannelWidths>) {
    let mut consumers = vec![Vec::new(); nodes.len()];
    for (id, node) in nodes.iter().enumerate() {
        for connection in &node.inputs {
            consumers[connection.source].push(id);
        }
    }
    let mut frontier: Vec<_> = (0..nodes.len()).filter(|&id| signals[id]).collect();
    let mut active = vec![false; nodes.len()];
    while let Some(id) = frontier.pop() {
        if active[id]
            || plan.muted[id]
            || matches!(
                nodes[id].processor,
                Processor::Silent | Processor::Unsupported
            )
        {
            continue;
        }
        active[id] = true;
        frontier.extend_from_slice(&consumers[id]);
    }
    let mut widths = vec![
        ChannelWidths {
            input: 1,
            output: Outputs::Bus(1)
        };
        nodes.len()
    ];
    let mut pending = VecDeque::from(plan.order.clone());
    let mut queued = vec![true; nodes.len()];
    // Audio widths may travel back to a delay writer through a feedback edge.
    // Start at mono and revisit consumers when an output width increases.
    while let Some(id) = pending.pop_front() {
        queued[id] = false;
        if plan.muted[id] {
            continue;
        }
        let node = &nodes[id];
        let mut next = node.channel_widths(node.connected_width(&widths));
        if !active[id] && node.processor.outputs_mono_when_inactive() {
            next.output = Outputs::Bus(1);
        }
        if widths[id].output != next.output {
            pending.extend(
                consumers[id]
                    .iter()
                    .copied()
                    .filter(|&id| !std::mem::replace(&mut queued[id], true)),
            );
        }
        widths[id] = next;
    }
    (active, widths)
}

struct GraphPlan {
    order: Vec<usize>,
    muted: Vec<bool>,
    feedback: Vec<bool>,
}

impl GraphPlan {
    fn new(nodes: &[Node], signals: &[bool]) -> Result<Self, RenderError> {
        let mut feedback = vec![false; nodes.len()];
        let (mut order, outputs) = dependency_order(nodes, &feedback);
        validate_processors(nodes, &outputs, signals)?;
        let mut muted = cyclic_nodes(&order, &outputs);
        for (id, node) in nodes.iter().enumerate() {
            feedback[id] = muted[id] && matches!(node.processor, Processor::Delay(_));
        }
        if feedback.iter().any(|&value| value) {
            let (acyclic_order, outputs) = dependency_order(nodes, &feedback);
            muted = cyclic_nodes(&acyclic_order, &outputs);
            order = acyclic_order;
        }
        Ok(Self {
            order,
            muted,
            feedback,
        })
    }
}

fn dependency_order(nodes: &[Node], feedback: &[bool]) -> (Vec<usize>, Vec<Vec<usize>>) {
    // Iterative DFS keeps author-controlled graph depth off the call stack.
    let mut seen = vec![false; nodes.len()];
    let mut order = Vec::with_capacity(nodes.len());
    let mut stack = Vec::new();
    for root in 0..nodes.len() {
        if std::mem::replace(&mut seen[root], true) {
            continue;
        }
        stack.push((root, nodes[root].dependencies(feedback[root])));
        while let Some((id, inputs)) = stack.last_mut() {
            if let Some(next) = inputs.next() {
                if !std::mem::replace(&mut seen[next], true) {
                    stack.push((next, nodes[next].dependencies(feedback[next])));
                }
            } else {
                order.push(*id);
                stack.pop();
            }
        }
    }
    let mut outputs = vec![Vec::new(); nodes.len()];
    for (id, node) in nodes.iter().enumerate() {
        for source in node.dependencies(feedback[id]) {
            outputs[source].push(id);
        }
    }
    (order, outputs)
}

fn validate_processors(
    nodes: &[Node],
    outputs: &[Vec<usize>],
    signals: &[bool],
) -> Result<(), RenderError> {
    // Validate on the original edges so a cycle with an unsupported processor
    // cannot silently render a graph that requires a processing backend.
    let mut seen = vec![false; nodes.len()];
    let mut frontier: Vec<_> = (0..nodes.len()).filter(|&id| signals[id]).collect();
    while let Some(id) = frontier.pop() {
        if !std::mem::replace(&mut seen[id], true) {
            if matches!(nodes[id].processor, Processor::Unsupported) {
                return Err(RenderError::Unsupported);
            }
            frontier.extend_from_slice(&outputs[id]);
        }
    }
    Ok(())
}

fn cyclic_nodes(order: &[usize], outputs: &[Vec<usize>]) -> Vec<bool> {
    let mut seen = vec![false; order.len()];
    let mut cyclic = vec![false; order.len()];
    let mut component = Vec::new();
    for &root in order.iter().rev() {
        if std::mem::replace(&mut seen[root], true) {
            continue;
        }
        component.clear();
        component.push(root);
        let mut cursor = 0;
        while let Some(&id) = component.get(cursor) {
            component.extend(
                outputs[id]
                    .iter()
                    .copied()
                    .filter(|&next| !std::mem::replace(&mut seen[next], true)),
            );
            cursor += 1;
        }
        if component.len() > 1 || outputs[root].contains(&root) {
            for &id in &component {
                cyclic[id] = true;
            }
        }
    }
    cyclic
}

pub(super) type Block = Vec<f32>;

pub(super) fn apply_gain(
    gain: &mut Param,
    start: usize,
    end: usize,
    output: &mut [impl AsMut<[f32]>],
) {
    let mut frame = start;
    while frame < end {
        let value = gain.at(frame);
        let span_end = end.min(gain.next_change().unwrap_or(end));
        for channel in &mut *output {
            for sample in &mut channel.as_mut()[frame - start..span_end - start] {
                *sample *= value;
            }
        }
        frame = span_end;
    }
}

pub(super) fn speaker_mix_routes(
    speakers: bool,
    source: usize,
    target: usize,
) -> Option<&'static [(usize, usize, f32)]> {
    const HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;
    // (input channel, output channel, coefficient), per Web Audio speaker mixing.
    let routes: &[(usize, usize, f32)] = match (speakers, source, target) {
        (true, 1, 2 | 4) => &[(0, 0, 1.0), (0, 1, 1.0)],
        (true, 1, 6) => &[(0, 2, 1.0)],
        (true, 2, 1) => &[(0, 0, 0.5), (1, 0, 0.5)],
        (true, 4, 1) => &[(0, 0, 0.25), (1, 0, 0.25), (2, 0, 0.25), (3, 0, 0.25)],
        (true, 4, 2) => &[(0, 0, 0.5), (1, 1, 0.5), (2, 0, 0.5), (3, 1, 0.5)],
        (true, 4, 6) => &[(0, 0, 1.0), (1, 1, 1.0), (2, 4, 1.0), (3, 5, 1.0)],
        (true, 6, 1) => &[
            (0, 0, HALF_POWER),
            (1, 0, HALF_POWER),
            (2, 0, 1.0),
            (4, 0, 0.5),
            (5, 0, 0.5),
        ],
        (true, 6, 2) => &[
            (0, 0, 1.0),
            (1, 1, 1.0),
            (2, 0, HALF_POWER),
            (2, 1, HALF_POWER),
            (4, 0, HALF_POWER),
            (5, 1, HALF_POWER),
        ],
        (true, 6, 4) => &[
            (0, 0, 1.0),
            (1, 1, 1.0),
            (2, 0, HALF_POWER),
            (2, 1, HALF_POWER),
            (4, 2, 1.0),
            (5, 3, 1.0),
        ],
        _ => return None,
    };
    Some(routes)
}

fn mix(source: &[Block], target: &mut [Block], frames: usize, speakers: bool) {
    if let Some(routes) = speaker_mix_routes(speakers, source.len(), target.len()) {
        for &(input, output, gain) in routes {
            add(&source[input], &mut target[output], frames, gain);
        }
    } else {
        for (input, output) in source.iter().zip(target) {
            add(input, output, frames, 1.0);
        }
    }
}

fn apply_stereo_pan(
    pan: &mut Param,
    start: usize,
    end: usize,
    input_width: usize,
    output: &mut [Block],
) {
    let [left, right] = output else {
        unreachable!("StereoPanner has two output channels");
    };
    let mut frame = start;
    while frame < end {
        let value = f64::from(pan.at(frame));
        let span_end = end.min(pan.next_change().unwrap_or(end));
        let range = frame - start..span_end - start;
        if input_width == 1 || value != 0.0 {
            pan_channels(
                value,
                input_width,
                &mut left[range.clone()],
                &mut right[range],
                |position| {
                    if position == 1.0 {
                        (0.0, 1.0)
                    } else {
                        equal_power_gains(position)
                    }
                },
            );
        }
        frame = span_end;
    }
}

fn add(source: &Block, target: &mut Block, frames: usize, gain: f32) {
    for (output, &input) in target[..frames].iter_mut().zip(&source[..frames]) {
        *output += gain * input;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{DistanceModel, PannerSettings, PanningModel, Param, Waveform};

    #[test]
    fn hrtf_panner_retains_the_binaural_tail_when_rendering_resumes() {
        let rate = 44_100.0;
        let graph = || {
            let node = |source: Option<usize>, processor| Node {
                inputs: source
                    .into_iter()
                    .map(|source| InputConnection {
                        source,
                        input: 0,
                        output: 0,
                    })
                    .collect(),
                channels: Channels {
                    count: 2,
                    mode: ChannelMode::ClampedMax,
                    speakers: true,
                },
                processor,
            };
            let source = ConstantSource::new(Param::constant(1.0, false), 127, 128);
            let settings = PannerSettings {
                panning_model: PanningModel::Hrtf,
                distance_model: DistanceModel::Inverse,
                ref_distance: 1.0,
                max_distance: 10000.0,
                rolloff_factor: 0.0,
                cone_inner_angle: 360.0,
                cone_outer_angle: 360.0,
                cone_outer_gain: 0.0,
            };
            let parameters = [
                1.0, 0.0, -1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0,
            ]
            .map(|value| Param::constant(value, false));
            let panner = Panner::new(parameters, settings, rate);
            vec![
                node(None, Processor::ConstantSource(Box::new(source))),
                node(Some(0), Processor::Panner(Box::new(panner))),
                node(Some(1), Processor::Destination),
            ]
        };
        let continuous = render(graph(), 2, RenderFrames::new(512, 128).unwrap(), rate)
            .ok()
            .expect("HRTF should render");
        let mut suspended = RenderSession::new(RenderFrames::new(512, 128).unwrap(), rate);
        assert!(suspended.render_until(graph(), 2, 128, &[0, 1, 2]).is_ok());
        assert!(suspended.render_until(graph(), 2, 512, &[0, 1, 2]).is_ok());
        assert_eq!(suspended.take_channels(), continuous.channels);
        let ears = [&continuous.channels[0], &continuous.channels[1]];
        let [left_energy, right_energy] = ears.map(|channel| {
            channel[128 * SAMPLE_BYTES..]
                .as_chunks::<SAMPLE_BYTES>()
                .0
                .iter()
                .map(|sample| f32::from_ne_bytes(*sample).powi(2))
                .sum::<f32>()
        });
        assert!(left_energy > 0.0001 && right_energy > left_energy);
    }

    #[test]
    fn stereo_pan_shares_channel_mixing_and_preserves_exact_endpoints() {
        for (channels, position, expected) in [
            (1, 1.0, [0.0, 2.0]),
            (2, 0.0, [2.0, 3.0]),
            (2, -1.0, [5.0, 0.0]),
            (2, 1.0, [0.0, 5.0]),
        ] {
            let mut pan = Param::constant(position, false);
            let mut output = [vec![2.0; BLOCK], vec![3.0; BLOCK]];
            apply_stereo_pan(&mut pan, 0, 1, channels, &mut output);
            assert_eq!([output[0][0], output[1][0]], expected);
            assert_eq!([output[0][1], output[1][1]], [2.0, 3.0]);
        }
    }

    #[test]
    fn offline_feedback_marks_only_members_and_self_loops_in_deep_graphs() {
        let connect = |source| InputConnection {
            source,
            input: 0,
            output: 0,
        };
        let mut nodes: Vec<_> = (0usize..8192)
            .map(|id| Node {
                inputs: ((id + 1 < 8192).then_some(connect(id + 1)))
                    .into_iter()
                    .collect(),
                channels: Channels {
                    count: 1,
                    mode: ChannelMode::Max,
                    speakers: false,
                },
                processor: Processor::Analyser,
            })
            .collect();
        nodes[4].inputs.push(connect(2));
        nodes[8].inputs.push(connect(8));
        let mut signals = vec![false; nodes.len()];
        let GraphPlan {
            order,
            muted: cyclic,
            ..
        } = GraphPlan::new(&nodes, &signals).ok().unwrap();
        assert_eq!(order.len(), nodes.len());
        let muted: Vec<_> = cyclic
            .iter()
            .enumerate()
            .filter_map(|(id, &cycle)| cycle.then_some(id))
            .collect();
        assert_eq!(muted, [2, 3, 4, 8]);
        nodes[3].processor = Processor::Unsupported;
        assert!(GraphPlan::new(&nodes, &signals).is_ok());
        signals[6] = true;
        assert!(matches!(
            GraphPlan::new(&nodes, &signals),
            Err(RenderError::Unsupported)
        ));
    }

    #[test]
    fn rendered_time_includes_the_last_partial_quantum() {
        let destination = Node {
            inputs: Vec::new(),
            channels: Channels {
                count: 1,
                mode: ChannelMode::Explicit,
                speakers: true,
            },
            processor: Processor::Destination,
        };
        let frames = RenderFrames::new(270, 96).unwrap();
        let rendered = render(vec![destination], 0, frames, 8192.0).ok().unwrap();
        assert_eq!(rendered.channels[0].len(), 270 * size_of::<f32>());
        assert_eq!(rendered.duration, 288.0 / 8192.0);
    }

    #[test]
    fn offline_channel_widths_distinguish_mix_mode_from_fixed_stereo_output() {
        let mut node = Node {
            inputs: vec![],
            channels: Channels {
                count: 2,
                mode: ChannelMode::Max,
                speakers: true,
            },
            processor: Processor::Analyser,
        };
        for (mode, connected, expected) in [
            (ChannelMode::Max, 6, 6),
            (ChannelMode::ClampedMax, 6, 2),
            (ChannelMode::ClampedMax, 1, 1),
            (ChannelMode::Explicit, 1, 2),
        ] {
            node.channels.mode = mode;
            let widths = node.channel_widths(connected);
            assert_eq!(
                (widths.input, widths.output.channel_count()),
                (expected, expected)
            );
        }
        node.channels.mode = ChannelMode::ClampedMax;
        node.processor = Processor::StereoPanner(Box::new(Param::constant(0.0, false)));
        let widths = node.channel_widths(1);
        assert_eq!((widths.input, widths.output.channel_count()), (1, 2));
    }

    #[test]
    fn offline_audio_prunes_silent_edges_after_resolving_channel_widths() {
        let node = |processor, inputs, count, mode| Node {
            processor,
            inputs,
            channels: Channels {
                count,
                mode,
                speakers: true,
            },
        };
        let oscillator = Oscillator::new(
            Waveform::Sine,
            Param::constant(440.0, false),
            Param::constant(0.0, false),
            0.0,
            f64::INFINITY,
            8192.0,
        );
        let inputs = [1, 2, 3]
            .into_iter()
            .map(|source| InputConnection {
                source,
                output: 0,
                input: 0,
            })
            .collect();
        let mut nodes = [
            node(Processor::Analyser, inputs, 1, ChannelMode::Max),
            node(
                Processor::Oscillator(Box::new(oscillator)),
                vec![],
                4,
                ChannelMode::Explicit,
            ),
            node(Processor::Silent, vec![], 4, ChannelMode::Explicit),
            node(Processor::Analyser, vec![], 2, ChannelMode::Explicit),
        ];
        let signals = nodes
            .each_ref()
            .map(|node| node.processor.generates_signal(0, 0));
        let plan = GraphPlan::new(&nodes, &signals)
            .ok()
            .expect("supported graph");
        let Prepared { active, widths, .. } = prepare(
            &mut nodes,
            &plan,
            &Progress {
                range: 0..128,
                retained_samples: 0,
                remaining_work: MAX_SAMPLE_OPERATIONS,
                signals: &signals,
            },
            &RenderFrames::new(128, 128).unwrap(),
            128,
            8192.0,
            &mut WaveTables::new(8192.0),
        )
        .ok()
        .expect("small graph should fit within the renderer budget");
        assert!(
            widths
                .into_iter()
                .map(|width| width.output.channel_count())
                .eq([2, 1, 1, 2])
        );
        assert_eq!(active, [true, true, false, false]);
        assert!(
            nodes[0]
                .inputs
                .iter()
                .map(|connection| connection.source)
                .eq([1])
        );
    }

    #[test]
    fn buffer_source_interpolation_is_charged_only_for_playing_quanta() {
        use crate::dsp::{BufferSourceOptions, BufferSourceSchedule};

        let rate = 8192.0;
        let quantum = 128;
        let length = 4 * quantum;
        let render = |samples| {
            let source = BufferSource::new(
                vec![vec![1.0; samples]],
                [Param::constant(1.0, true), Param::constant(0.0, true)],
                BufferSourceOptions {
                    has_buffer: true,
                    schedule: BufferSourceSchedule::new(quantum as f64 / rate, f64::INFINITY, rate),
                    sample_rate: rate,
                    context_rate: rate,
                    offset: 0.0,
                    duration: f64::INFINITY,
                    loop_points: None,
                },
            );
            let node = |processor, inputs| Node {
                processor,
                inputs,
                channels: Channels {
                    count: 1,
                    mode: ChannelMode::Explicit,
                    speakers: true,
                },
            };
            let nodes = vec![
                node(Processor::BufferSource(Box::new(source)), vec![]),
                node(
                    Processor::Destination,
                    vec![InputConnection {
                        source: 0,
                        output: 0,
                        input: 0,
                    }],
                ),
            ];
            let mut session = RenderSession::new(RenderFrames::new(length, quantum).unwrap(), rate);
            // Budget for both buses and their connection, plus one quantum of playback.
            session.remaining_work = 3 * length + 5 * quantum;
            session.render_until(nodes, 1, length, &[])
        };
        assert!(render(quantum).is_ok());
        assert!(matches!(render(quantum + 1), Err(RenderError::Capacity)));
    }

    #[test]
    fn k_rate_parameter_samples_downmixed_input_once_per_render_quantum() {
        use crate::dsp::{BufferSourceOptions, BufferSourceSchedule};

        let rate = 8192.0;
        let length = 257;
        let mut offset = Param::constant(1.0, true);
        offset.connect(2, 0);
        let mut right_channel = vec![6.0; length];
        right_channel[0] = 2.0;
        right_channel[256] = 10.0;
        let modulator = BufferSource::new(
            vec![vec![2.0; length], right_channel],
            [Param::constant(1.0, true), Param::constant(0.0, true)],
            BufferSourceOptions {
                has_buffer: true,
                schedule: BufferSourceSchedule::new(0.0, f64::INFINITY, rate),
                sample_rate: rate,
                context_rate: rate,
                offset: 0.0,
                duration: f64::INFINITY,
                loop_points: None,
            },
        );
        let node = |processor, inputs| Node {
            processor,
            inputs,
            channels: Channels {
                count: 1,
                mode: ChannelMode::Explicit,
                speakers: true,
            },
        };
        let nodes = vec![
            node(
                Processor::Destination,
                vec![InputConnection {
                    source: 1,
                    output: 0,
                    input: 0,
                }],
            ),
            node(
                Processor::ConstantSource(Box::new(ConstantSource::new(offset, 0, length))),
                vec![],
            ),
            node(Processor::BufferSource(Box::new(modulator)), vec![]),
        ];
        let rendered = render(nodes, 0, RenderFrames::new(length, 256).unwrap(), rate)
            .ok()
            .expect("valid modulation graph");
        let samples: Vec<_> = rendered.channels[0]
            .as_chunks::<SAMPLE_BYTES>()
            .0
            .iter()
            .copied()
            .map(f32::from_ne_bytes)
            .collect();
        assert_eq!(samples[..256], [3.0; 256]);
        assert_eq!(samples[256], 7.0);
        assert!(
            rendered
                .observations
                .iter()
                .any(|(id, observation)| matches!(
                    (id, observation),
                    (1, Observation::ConstantSourceOffset(1.0))
                ))
        );
    }
}

#[cfg(test)]
mod speaker_mix_tests {
    use super::{BLOCK, mix};

    #[test]
    fn surround_downmix_accumulates_center_and_surround_but_omits_lfe() {
        let input = [1.0, 2.0, 3.0, 100.0, 5.0, 6.0].map(|sample| vec![sample; BLOCK]);
        let mut stereo = vec![vec![1.0; BLOCK]; 2];
        mix(&input, &mut stereo, 2, true);
        let half_power = std::f32::consts::FRAC_1_SQRT_2;
        for (channel, expected) in stereo
            .iter()
            .zip([2.0 + 8.0 * half_power, 3.0 + 9.0 * half_power])
        {
            assert!(channel[..2].iter().all(|v| (v - expected).abs() < 1e-6));
            assert!(channel[2..].iter().all(|&v| v == 1.0));
        }
    }

    #[test]
    fn mono_upmix_uses_center_only_for_speaker_interpretation() {
        for (speakers, active) in [(true, 2), (false, 0)] {
            let mut output = vec![vec![0.0; BLOCK]; 6];
            mix(&[vec![1.0; BLOCK]], &mut output, BLOCK, speakers);
            for (index, channel) in output.iter().enumerate() {
                let expected = if index == active { 1.0 } else { 0.0 };
                assert_eq!(*channel, [expected; BLOCK]);
            }
        }
    }
}
