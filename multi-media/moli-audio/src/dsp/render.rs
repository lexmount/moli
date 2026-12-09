use super::panner::{equal_power_gains, pan_channels};
use super::{
    BufferSource, Compressor, ConstantSource, MAX_FFT_SIZE, Oscillator, Param,
    oscillator::WaveTables,
};
use std::ops::Range;

pub(super) const BLOCK: usize = 128;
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
    Compressor(Box<Compressor>),
    Gain(Box<Param>),
    StereoPanner(Box<Param>),
    Iir(Box<super::IirFilter>),
    Biquad(Box<super::Biquad>),
    Analyser,
    Panner(Box<super::Panner>),
    Destination,
    WaveShaper(Box<super::WaveShaper>),
    Unsupported { generates_signal: bool },
}

impl Processor {
    fn outputs_mono_when_inactive(&self) -> bool {
        matches!(self, Self::ChannelMerger(_) | Self::Gain(_))
    }

    fn parameters(&self) -> &[Param] {
        match self {
            Self::Oscillator(node) => &node.parameters,
            Self::ConstantSource(node) => std::slice::from_ref(&node.offset),
            Self::BufferSource(node) => &node.parameters,
            Self::Compressor(node) => &node.parameters,
            Self::Gain(param) | Self::StereoPanner(param) => std::slice::from_ref(param.as_ref()),
            _ => &[],
        }
    }

    fn parameters_mut(&mut self) -> &mut [Param] {
        match self {
            Self::Oscillator(node) => &mut node.parameters,
            Self::ConstantSource(node) => std::slice::from_mut(&mut node.offset),
            Self::BufferSource(node) => &mut node.parameters,
            Self::Compressor(node) => &mut node.parameters,
            Self::Gain(param) | Self::StereoPanner(param) => std::slice::from_mut(param.as_mut()),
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
    BiquadParameters([f32; 4]),
    PannerParameters([f32; 15]),
    ConstantSourceOffset(f32),
    BufferSource {
        parameters: Option<[f32; 2]>,
        ended_at: Option<usize>,
    },
    Gain(f32),
    StereoPan(f32),
    Compressor {
        reduction: f64,
        parameters: [f32; 5],
    },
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
}

impl RenderFrames {
    pub fn new(output: usize, quantum: usize) -> Option<Self> {
        Some(Self {
            output,
            processing: output.checked_next_multiple_of(quantum)?,
            quantum,
        })
    }

    pub fn processing_frames(&self) -> usize {
        self.processing
    }
}

#[derive(Clone, Copy)]
struct ChannelWidths {
    input: usize,
    output: Outputs,
}

#[derive(Clone, Copy)]
enum Outputs {
    Bus(usize),
    MonoPorts(usize),
}

impl Outputs {
    fn channel_count(self) -> usize {
        match self {
            Self::Bus(count) | Self::MonoPorts(count) => count,
        }
    }

    fn port(self, index: usize) -> Range<usize> {
        match self {
            Self::Bus(count) => 0..count,
            Self::MonoPorts(_) => index..index + 1,
        }
    }
}

impl Node {
    fn dependencies(&self) -> impl Iterator<Item = usize> {
        self.inputs
            .iter()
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
}

struct Prepared {
    remaining_work: usize,
    active: Vec<bool>,
    widths: Vec<ChannelWidths>,
    silent_input_widths: Vec<usize>,
}

pub fn render(
    mut nodes: Vec<Node>,
    destination: usize,
    frames: RenderFrames,
    rate: f64,
) -> Result<Rendered, RenderError> {
    let (order, cyclic) = dependency_order(&nodes)?;
    let output_samples = frames
        .output
        .saturating_mul(nodes[destination].channels.count);
    let mut wave_tables = WaveTables::new(rate);
    let Prepared {
        mut remaining_work,
        active,
        mut widths,
        silent_input_widths,
    } = prepare(
        &mut nodes,
        &order,
        &cyclic,
        output_samples,
        &frames,
        rate,
        &mut wave_tables,
    )?;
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
    let order: Vec<_> = order.into_iter().filter(|&id| active[id]).collect();
    let track_activity = nodes
        .iter()
        .any(|node| node.processor.outputs_mono_when_inactive());
    let dynamic_channels = track_activity || nodes.iter().any(|node| {
        matches!(&node.processor, Processor::BufferSource(source) if source.channel_count() > 1)
    });
    let mut active_until = vec![0; nodes.len()];
    let compressor_delay = Compressor::delay_frames(rate);
    let mut buffers: Vec<Vec<[f32; BLOCK]>> = active
        .iter()
        .zip(&widths)
        .map(|(&active, width)| {
            vec![
                [0.0; BLOCK];
                if active {
                    width.output.channel_count()
                } else {
                    0
                }
            ]
        })
        .collect();
    let history_length = frames.processing.min(MAX_FFT_SIZE);
    let history_start = frames.processing - history_length;
    let mut history: Vec<_> = nodes
        .iter()
        .zip(&active)
        .map(|(node, &active)| {
            if active && matches!(node.processor, Processor::Analyser) {
                vec![0.0; history_length]
            } else {
                Vec::new()
            }
        })
        .collect();

    let mut start = 0;
    while start < frames.processing && !order.is_empty() {
        let quantum_offset = start % frames.quantum;
        let block_length = BLOCK.min(frames.quantum - quantum_offset);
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
                let (inputs, mono) = param.modulation_buffer(start);
                mono[..count].fill(0.0);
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
            if quantum_offset == 0 {
                let quantum_end = start + frames.quantum;
                let input_active = track_activity
                    && node
                        .inputs
                        .iter()
                        .any(|connection| active_until[connection.source] > start);
                let processing = match &mut node.processor {
                    Processor::BufferSource(source) => {
                        let playing = source.begin_quantum(start, quantum_end);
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
                    _ => input_active,
                };
                if track_activity && processing {
                    active_until[id] = active_until[id].max(quantum_end);
                }
                if dynamic_channels && !matches!(node.processor, Processor::BufferSource(_)) {
                    let input_width = node.connected_width(&widths).max(silent_input_widths[id]);
                    widths[id] = node.channel_widths(input_width);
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
            let buffer = &mut buffers[id][..output_width];
            match &mut node.processor {
                Processor::Oscillator(oscillator) => {
                    oscillator.render(
                        start,
                        &mut buffer[0][..block_length],
                        &mut wave_tables,
                        &mut remaining_work,
                    )?;
                }
                Processor::ConstantSource(source) => {
                    source.render(start, &mut buffer[0][..block_length]);
                }
                Processor::BufferSource(source) => source.render(start, block_length, buffer),
                Processor::Compressor(compressor) => {
                    if let (1, [left, right]) = (input_width, &mut *buffer) {
                        right[..block_length].copy_from_slice(&left[..block_length]);
                    }
                    compressor.render(block_length, buffer, rate);
                }
                Processor::WaveShaper(shaper) => {
                    shaper.render(block_length, input_width, buffer);
                }
                Processor::Gain(gain) => apply_gain(gain, start, end, buffer),
                Processor::StereoPanner(pan) => {
                    apply_stereo_pan(pan, start, end, input_width, buffer)
                }
                Processor::Analyser if end > history_start => {
                    let mut mono = [[0.0; BLOCK]];
                    mix(buffer, &mut mono, block_length, true);
                    let first = history_start.max(start);
                    history[id][first - history_start..end - history_start]
                        .copy_from_slice(&mono[0][first - start..block_length]);
                }
                Processor::Panner(panner) => {
                    if quantum_offset == 0 {
                        panner.begin_quantum(start);
                    }
                    panner.render(start, end, input_width, buffer);
                }
                Processor::Destination if start < frames.output => {
                    let output_end = end.min(frames.output);
                    for (output, samples) in channels.iter_mut().zip(buffer) {
                        let (output, _) = output[start * SAMPLE_BYTES..output_end * SAMPLE_BYTES]
                            .as_chunks_mut::<SAMPLE_BYTES>();
                        for (bytes, sample) in output.iter_mut().zip(samples) {
                            *bytes = sample.to_ne_bytes();
                        }
                    }
                }
                Processor::Iir(filter) => filter.render(block_length, buffer),
                Processor::Biquad(filter) => {
                    if quantum_offset == 0 {
                        filter.begin_quantum(start);
                    }
                    filter.render(start, end, rate, buffer);
                }
                _ => {}
            }
        }
        start = end;
    }

    let observations = nodes
        .into_iter()
        .zip(history)
        .enumerate()
        .filter_map(|(id, (node, samples))| match node.processor {
            Processor::Analyser if !samples.is_empty() => {
                Some((id, Observation::Waveform(samples)))
            }
            Processor::Oscillator(oscillator) if active[id] => Some((
                id,
                Observation::OscillatorParameters(oscillator.parameter_values()),
            )),
            Processor::Biquad(filter) if active[id] => {
                Some((id, Observation::BiquadParameters(filter.parameter_values())))
            }
            Processor::Panner(panner) if active[id] => {
                Some((id, Observation::PannerParameters(panner.parameter_values())))
            }
            Processor::ConstantSource(source) if active[id] => {
                Some((id, Observation::ConstantSourceOffset(source.offset())))
            }
            Processor::BufferSource(source) => Some((
                id,
                Observation::BufferSource {
                    parameters: active[id].then(|| source.parameter_values()),
                    ended_at: source.ended_at(frames.processing),
                },
            )),
            Processor::Gain(mut gain) => {
                if !active[id] {
                    gain.begin_quantum(frames.processing.saturating_sub(frames.quantum));
                }
                Some((id, Observation::Gain(gain.current_value())))
            }
            Processor::StereoPanner(mut pan) => {
                if !active[id] {
                    pan.begin_quantum(frames.processing.saturating_sub(frames.quantum));
                }
                Some((id, Observation::StereoPan(pan.current_value())))
            }
            Processor::Compressor(compressor) if active[id] => Some((
                id,
                Observation::Compressor {
                    reduction: compressor.reduction(),
                    parameters: compressor.parameter_values(),
                },
            )),
            _ => None,
        })
        .collect();
    Ok(Rendered {
        duration: frames.processing as f64 / rate,
        channels,
        observations,
    })
}

fn prepare(
    nodes: &mut [Node],
    order: &[usize],
    cyclic: &[bool],
    output_samples: usize,
    frames: &RenderFrames,
    rate: f64,
    wave_tables: &mut WaveTables,
) -> Result<Prepared, RenderError> {
    let mut active = vec![false; nodes.len()];
    let mut widths = vec![
        ChannelWidths {
            input: 1,
            output: Outputs::Bus(1)
        };
        nodes.len()
    ];
    let mut silent_input_widths = vec![1; nodes.len()];
    let mut storage_samples = output_samples;
    let mut work_per_frame = 0usize;
    let mut modulation_operations = 0usize;
    for &id in order {
        let node = &mut nodes[id];
        // Cycles have no implemented delay node to break the feedback path.
        if cyclic[id] {
            continue;
        }
        let ChannelWidths { input, output } = node.channel_widths(node.connected_width(&widths));
        widths[id] = ChannelWidths { input, output };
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
        active[id] = match &node.processor {
            Processor::Oscillator(_) | Processor::ConstantSource(_) => true,
            Processor::BufferSource(source) => source.generates_signal(),
            Processor::Silent | Processor::Unsupported { .. } => false,
            Processor::WaveShaper(ref shaper) => {
                shaper.generates_signal() || !node.inputs.is_empty()
            }
            _ => !node.inputs.is_empty(),
        };
        if !active[id] {
            if node.processor.outputs_mono_when_inactive() {
                widths[id].output = Outputs::Bus(1);
            }
            continue;
        }
        let output = output.channel_count();
        storage_samples = storage_samples.saturating_add(output * BLOCK);
        if matches!(node.processor, Processor::Panner(_)) {
            work_per_frame = work_per_frame.saturating_add(32);
        }
        if matches!(node.processor, Processor::StereoPanner(_)) {
            work_per_frame = work_per_frame.saturating_add(3 * output);
        }
        let retained = match &node.processor {
            Processor::Analyser => frames.processing.min(MAX_FFT_SIZE),
            Processor::BufferSource(source) => {
                work_per_frame = work_per_frame.saturating_add(5 * output);
                source.sample_count()
            }
            Processor::WaveShaper(shaper) => {
                work_per_frame =
                    work_per_frame.saturating_add(shaper.work_per_channel().saturating_mul(output));
                shaper.storage_samples(output)
            }
            Processor::Compressor(_) => input * Compressor::delay_frames(rate),
            Processor::Oscillator(oscillator) => {
                wave_tables.reserve(oscillator.waveform());
                0
            }
            Processor::Biquad(_) => {
                // Charge per-frame coefficient changes and per-channel filtering.
                work_per_frame = work_per_frame.saturating_add(32 + 10 * output);
                super::Biquad::storage_samples(output)
            }
            Processor::Iir(filter) => {
                work_per_frame = work_per_frame.saturating_add(output * filter.work_per_channel());
                super::IirFilter::storage_samples(output)
            }
            _ => 0,
        };
        storage_samples = storage_samples.saturating_add(retained);
        work_per_frame = work_per_frame
            .saturating_add(output)
            .saturating_add(input.saturating_mul(node.inputs.len()));
        if matches!(node.processor, Processor::Gain(_)) {
            work_per_frame = work_per_frame.saturating_add(output);
        }
        for param in node.processor.parameters_mut() {
            param.inputs.retain(|input| active[input.source]);
            if param.inputs.is_empty() {
                continue;
            }
            storage_samples = storage_samples.saturating_add(BLOCK);
            let operations = param.inputs.iter().fold(1usize, |total, input| {
                total.saturating_add(widths[input.source].output.port(input.output).len())
            });
            let samples =
                param.modulation_frames(frames.quantum, 0) * (frames.processing / frames.quantum);
            modulation_operations =
                modulation_operations.saturating_add(samples.saturating_mul(operations));
        }
    }
    storage_samples = storage_samples.saturating_add(wave_tables.max_samples());
    if storage_samples > MAX_PCM_SAMPLES
        || frames
            .processing
            .saturating_mul(work_per_frame)
            .saturating_add(modulation_operations)
            > MAX_SAMPLE_OPERATIONS
    {
        return Err(RenderError::Capacity);
    }
    Ok(Prepared {
        remaining_work: MAX_SAMPLE_OPERATIONS - processing_length.saturating_mul(work_per_frame),
        active,
        widths,
        silent_input_widths,
    })
}

fn dependency_order(nodes: &[Node]) -> Result<(Vec<usize>, Vec<bool>), RenderError> {
    // Two iterative DFS passes find strongly connected components without
    // placing author-controlled graph depth on the Rust call stack.
    let mut seen = vec![false; nodes.len()];
    let mut order = Vec::with_capacity(nodes.len());
    let mut stack = Vec::new();
    for root in 0..nodes.len() {
        if std::mem::replace(&mut seen[root], true) {
            continue;
        }
        stack.push((root, nodes[root].dependencies()));
        while let Some((id, inputs)) = stack.last_mut() {
            if let Some(next) = inputs.next() {
                if !std::mem::replace(&mut seen[next], true) {
                    stack.push((next, nodes[next].dependencies()));
                }
            } else {
                order.push(*id);
                stack.pop();
            }
        }
    }
    let mut outputs = vec![Vec::new(); nodes.len()];
    let mut signals = Vec::new();
    for (id, node) in nodes.iter().enumerate() {
        for source in node.dependencies() {
            outputs[source].push(id);
        }
        match &node.processor {
            Processor::Oscillator(_) | Processor::ConstantSource(_) => signals.push(id),
            Processor::BufferSource(source) if source.generates_signal() => signals.push(id),
            Processor::Unsupported {
                generates_signal: true,
            } => return Err(RenderError::Unsupported),
            _ => {}
        }
    }
    // Validate before muting feedback. In particular a cycle containing an
    // unsupported delay could carry signal and must still reject rendering.
    validate_processors(nodes, &outputs, signals, &mut seen)?;
    let cyclic = cyclic_nodes(&order, &outputs, &mut seen);
    Ok((order, cyclic))
}

fn validate_processors(
    nodes: &[Node],
    outputs: &[Vec<usize>],
    mut signals: Vec<usize>,
    seen: &mut [bool],
) -> Result<(), RenderError> {
    seen.fill(false);
    while let Some(id) = signals.pop() {
        if !std::mem::replace(&mut seen[id], true) {
            if matches!(nodes[id].processor, Processor::Unsupported { .. }) {
                return Err(RenderError::Unsupported);
            }
            signals.extend_from_slice(&outputs[id]);
        }
    }
    Ok(())
}

fn cyclic_nodes(order: &[usize], outputs: &[Vec<usize>], seen: &mut [bool]) -> Vec<bool> {
    seen.fill(false);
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

pub(super) type Block = [f32; BLOCK];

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

fn speaker_mix_routes(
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
    use crate::dsp::{Param, Waveform};

    #[test]
    fn stereo_pan_shares_channel_mixing_and_preserves_exact_endpoints() {
        for (channels, position, expected) in [
            (1, 1.0, [0.0, 2.0]),
            (2, 0.0, [2.0, 3.0]),
            (2, -1.0, [5.0, 0.0]),
            (2, 1.0, [0.0, 5.0]),
        ] {
            let mut pan = Param::constant(position, false);
            let mut output = [[2.0; BLOCK], [3.0; BLOCK]];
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
        let (order, cyclic) = dependency_order(&nodes).ok().unwrap();
        assert_eq!(order.len(), nodes.len());
        let muted: Vec<_> = cyclic
            .iter()
            .enumerate()
            .filter_map(|(id, &cycle)| cycle.then_some(id))
            .collect();
        assert_eq!(muted, [2, 3, 4, 8]);
        nodes[3].processor = Processor::Unsupported {
            generates_signal: false,
        };
        assert!(dependency_order(&nodes).is_ok());
        nodes[6].processor = Processor::Oscillator(Box::new(Oscillator::new(
            Waveform::Sine,
            Param::constant(440.0, false),
            Param::constant(0.0, false),
            0.0,
            f64::INFINITY,
            8192.0,
        )));
        assert!(matches!(
            dependency_order(&nodes),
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
        let Prepared { active, widths, .. } = prepare(
            &mut nodes,
            &[1, 2, 3, 0],
            &[false; 4],
            0,
            &RenderFrames::new(128, 128).unwrap(),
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
        let input = [1.0, 2.0, 3.0, 100.0, 5.0, 6.0].map(|sample| [sample; BLOCK]);
        let mut stereo = [[1.0; BLOCK]; 2];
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
            let mut output = [[0.0; BLOCK]; 6];
            mix(&[[1.0; BLOCK]], &mut output, BLOCK, speakers);
            for (index, channel) in output.iter().enumerate() {
                let expected = if index == active { 1.0 } else { 0.0 };
                assert_eq!(*channel, [expected; BLOCK]);
            }
        }
    }
}
