use super::{Compressor, MAX_FFT_SIZE, Oscillator, Param, Waveform, oscillator::WaveTables};
use std::ops::Range;

const BLOCK: usize = 128;
// Rendering runs on the context owner. Bound both retained PCM and the
// amount of sample processing a single offline render can request.
pub const MAX_PCM_BYTES: usize = 128 * 1024 * 1024;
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

pub enum Processor {
    Silent,
    Gain(Box<Param>),
    BufferSource(Box<super::BufferSource>),
    Oscillator(Box<Oscillator>),
    ChannelMerger(usize),
    ChannelSplitter,
    Compressor(Box<Compressor>),
    Iir(Box<super::IirFilter>),
    Biquad(Box<super::Biquad>),
    Analyser,
    StereoPanner(Box<super::Param>),
    Panner(Box<super::Panner>),
    Destination,
    WaveShaper(Box<super::WaveShaper>),
    Unsupported { generates_signal: bool },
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
    Gain(f32),
    BufferSource {
        parameters: [f32; 2],
        ended: Option<usize>,
    },
    OscillatorParameters([f32; 2]),
    BiquadParameters([f32; 4]),
    StereoPan(f32),
    PannerParameters([f32; 15]),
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
    fn count(self) -> usize {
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
    fn channel_widths(&self, connected_width: usize) -> ChannelWidths {
        let input = match self.processor {
            Processor::BufferSource(ref source) => source.channel_count(),
            Processor::Oscillator(_) | Processor::Silent => 1,
            _ => match self.channels.mode {
                ChannelMode::Max => connected_width,
                ChannelMode::ClampedMax => connected_width.min(self.channels.count),
                ChannelMode::Explicit => self.channels.count,
            },
        };
        let output = match self.processor {
            Processor::ChannelMerger(ports) => Outputs::Bus(ports),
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
        active,
        mut widths,
        silent_input_widths,
    } = prepare(
        &mut nodes,
        &order,
        &cyclic,
        output_samples,
        frames.processing,
        rate,
        &wave_tables,
    )?;
    let byte_length = frames.output * SAMPLE_BYTES;
    let mut channels = Vec::with_capacity(widths[destination].output.count());
    for _ in 0..widths[destination].output.count() {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(byte_length)
            .map_err(|_| RenderError::Capacity)?;
        bytes.resize(byte_length, 0);
        channels.push(bytes);
    }
    let order: Vec<_> = order.into_iter().filter(|&id| active[id]).collect();
    let track_activity = order
        .iter()
        .any(|&id| matches!(nodes[id].processor, Processor::ChannelMerger(_)));
    let mut active_until = vec![0; if track_activity { nodes.len() } else { 0 }];
    let mut buffers: Vec<Vec<[f32; BLOCK]>> = active
        .iter()
        .zip(&widths)
        .map(|(&active, width)| vec![[0.0; BLOCK]; if active { width.output.count() } else { 0 }])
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
            let quantum_end = start + frames.quantum;
            let buffer_source_active = quantum_offset == 0
                && match &mut node.processor {
                    Processor::BufferSource(source) => source.begin_quantum(start, quantum_end),
                    _ => false,
                };
            if track_activity && quantum_offset == 0 {
                let input_active = node
                    .inputs
                    .iter()
                    .any(|edge| active_until[edge.source] > start);
                active_until[id] = match &node.processor {
                    Processor::Oscillator(source) if source.is_playing(start, quantum_end) => {
                        quantum_end
                    }
                    Processor::BufferSource(_) if buffer_source_active => quantum_end,
                    Processor::Oscillator(_) | Processor::BufferSource(_) => 0,
                    Processor::WaveShaper(shaper) if shaper.generates_signal() => quantum_end,
                    Processor::Compressor(_) if input_active => {
                        quantum_end.saturating_add(Compressor::delay_frames(rate))
                    }
                    Processor::Compressor(_) => active_until[id],
                    // An IIR filter can continue producing a tail without input.
                    Processor::Iir(_) if input_active => frames.processing,
                    Processor::Iir(_) => active_until[id],
                    _ if input_active => quantum_end,
                    _ => 0,
                };
                widths[id] =
                    node.channel_widths(node.connected_width(&widths).max(silent_input_widths[id]));
                if merger && active_until[id] <= start {
                    widths[id].output = Outputs::Bus(1);
                }
            }
            let input_width = widths[id].input;
            let output_width = widths[id].output.count();
            for channel in &mut buffers[id][..output_width] {
                channel[..block_length].fill(0.0);
            }
            if merger && track_activity && active_until[id] <= start {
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
                Processor::Gain(gain) => {
                    if quantum_offset == 0 {
                        gain.begin_quantum(start);
                    }
                    apply_gain(gain, start, end, buffer);
                }
                Processor::BufferSource(source) => source.render(start, block_length, buffer),
                Processor::Oscillator(oscillator) => {
                    if quantum_offset == 0 {
                        oscillator.begin_quantum(start);
                    }
                    oscillator.render(start, &mut buffer[0][..block_length], &mut wave_tables);
                }
                Processor::Compressor(compressor) => {
                    if quantum_offset == 0 {
                        compressor.begin_quantum(start);
                    }
                    compressor.render(block_length, &mut buffer[..input_width], rate);
                    if let (1, [left, right]) = (input_width, &mut *buffer) {
                        right[..block_length].copy_from_slice(&left[..block_length]);
                    }
                }
                Processor::WaveShaper(shaper) => {
                    shaper.render(block_length, input_width, buffer);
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
                Processor::StereoPanner(pan) => {
                    if quantum_offset == 0 {
                        pan.begin_quantum(start);
                    }
                    apply_stereo_pan(pan, start, end, input_width, buffer);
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
            Processor::BufferSource(source) => Some((
                id,
                Observation::BufferSource {
                    parameters: source.parameter_values(),
                    ended: source.ended_at(frames.output),
                },
            )),
            Processor::Gain(gain) if active[id] => {
                Some((id, Observation::Gain(gain.current_value())))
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
            Processor::StereoPanner(pan) if active[id] => {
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
        channels,
        observations,
    })
}

fn prepare(
    nodes: &mut [Node],
    order: &[usize],
    cyclic: &[bool],
    output_samples: usize,
    processing_length: usize,
    rate: f64,
    wave_tables: &WaveTables,
) -> Result<Prepared, RenderError> {
    let mut active = vec![false; nodes.len()];
    let mut silent_input_widths = vec![1; nodes.len()];
    let mut widths = vec![
        ChannelWidths {
            input: 1,
            output: Outputs::Bus(1)
        };
        nodes.len()
    ];
    let mut waveforms = [false; Waveform::COUNT];
    let mut storage_samples = output_samples;
    let mut work_per_frame = 0usize;
    for &id in order {
        let node = &mut nodes[id];
        // Cycles have no implemented delay node to break the feedback path.
        if cyclic[id] {
            continue;
        }
        let ChannelWidths { input, output } = node.channel_widths(node.connected_width(&widths));
        widths[id] = ChannelWidths { input, output };
        // Connected silence still affects mixing format after this edge is pruned.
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
        active[id] = match node.processor {
            Processor::Oscillator(_) => true,
            Processor::BufferSource(ref source) => source.generates_signal(),
            Processor::Silent | Processor::Unsupported { .. } => false,
            Processor::WaveShaper(ref shaper) => {
                shaper.generates_signal() || !node.inputs.is_empty()
            }
            _ => !node.inputs.is_empty(),
        };
        if !active[id] {
            if matches!(node.processor, Processor::ChannelMerger(_)) {
                widths[id].output = Outputs::Bus(1);
            }
            continue;
        }
        let output = output.count();
        if matches!(node.processor, Processor::ChannelMerger(_)) {
            for edge in &node.inputs {
                work_per_frame = work_per_frame
                    .saturating_add(widths[edge.source].output.port(edge.output).len());
            }
        }
        storage_samples = storage_samples.saturating_add(output * BLOCK);
        if matches!(node.processor, Processor::Panner(_)) {
            work_per_frame = work_per_frame.saturating_add(32);
        }
        if matches!(node.processor, Processor::StereoPanner(_)) {
            work_per_frame = work_per_frame.saturating_add(3 * output);
        }
        let retained = match &node.processor {
            Processor::Analyser => processing_length.min(MAX_FFT_SIZE),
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
                waveforms[oscillator.waveform() as usize] = true;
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
        if matches!(node.processor, Processor::Gain(_)) {
            work_per_frame = work_per_frame.saturating_add(output);
        }
        work_per_frame = work_per_frame
            .saturating_add(output)
            .saturating_add(input.saturating_mul(node.inputs.len()));
    }
    storage_samples = storage_samples.saturating_add(wave_tables.max_samples(waveforms));
    if storage_samples > MAX_PCM_BYTES / size_of::<f32>()
        || processing_length.saturating_mul(work_per_frame) > MAX_SAMPLE_OPERATIONS
    {
        return Err(RenderError::Capacity);
    }
    Ok(Prepared {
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
        stack.push((root, nodes[root].inputs.iter()));
        while let Some((id, inputs)) = stack.last_mut() {
            if let Some(input) = inputs.next() {
                let next = input.source;
                if !std::mem::replace(&mut seen[next], true) {
                    stack.push((next, nodes[next].inputs.iter()));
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
        for connection in &node.inputs {
            let input = connection.source;
            outputs[input].push(id);
        }
        match node.processor {
            Processor::Oscillator(_) => signals.push(id),
            Processor::BufferSource(ref source) if source.generates_signal() => signals.push(id),
            Processor::Unsupported {
                generates_signal: true,
            } => return Err(RenderError::Unsupported),
            _ => {}
        }
    }
    // Validate before muting feedback. In particular a cycle containing an
    // unsupported delay could carry signal and must still reject rendering.
    seen.fill(false);
    while let Some(id) = signals.pop() {
        if !std::mem::replace(&mut seen[id], true) {
            if matches!(nodes[id].processor, Processor::Unsupported { .. }) {
                return Err(RenderError::Unsupported);
            }
            signals.extend_from_slice(&outputs[id]);
        }
    }
    seen.fill(false);
    let mut cyclic = vec![false; nodes.len()];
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
        if component.len() > 1 || nodes[root].inputs.iter().any(|edge| edge.source == root) {
            for &id in &component {
                cyclic[id] = true;
            }
        }
    }
    Ok((order, cyclic))
}

pub(super) type Block = [f32; BLOCK];

fn apply_gain(gain: &mut Param, start: usize, end: usize, output: &mut [Block]) {
    let mut frame = start;
    while frame < end {
        let value = gain.at(frame);
        let span_end = end.min(gain.next_change().unwrap_or(end));
        for channel in &mut *output {
            for sample in &mut channel[frame - start..span_end - start] {
                *sample *= value;
            }
        }
        frame = span_end;
    }
}

fn mix(source: &[Block], target: &mut [Block], frames: usize, speakers: bool) {
    const HALF_POWER: f32 = std::f32::consts::FRAC_1_SQRT_2;
    // (input channel, output channel, coefficient), per Web Audio speaker mixing.
    let routes: &[(usize, usize, f32)] = match (speakers, source.len(), target.len()) {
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
        _ => {
            for (input, output) in source.iter().zip(target) {
                add(input, output, frames, 1.0);
            }
            return;
        }
    };
    for &(input, output, gain) in routes {
        add(&source[input], &mut target[output], frames, gain);
    }
}

fn apply_stereo_pan(
    pan: &mut super::Param,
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
        let samples = left[range.clone()].iter_mut().zip(&mut right[range]);
        if input_width == 1 {
            let (left_gain, right_gain) = pan_gains((value + 1.0) / 2.0);
            for (left, right) in samples {
                *right = *left * right_gain;
                *left *= left_gain;
            }
        } else if value < 0.0 {
            let (left_gain, right_gain) = pan_gains(value + 1.0);
            for (left, right) in samples {
                *left += *right * left_gain;
                *right *= right_gain;
            }
        } else if value > 0.0 {
            let (left_gain, right_gain) = pan_gains(value);
            for (left, right) in samples {
                *right += *left * right_gain;
                *left *= left_gain;
            }
        }
        frame = span_end;
    }
}

fn pan_gains(position: f64) -> (f32, f32) {
    if position == 1.0 {
        return (0.0, 1.0);
    }
    let (right, left) = (position * std::f64::consts::FRAC_PI_2).sin_cos();
    (left as f32, right as f32)
}

fn add(source: &Block, target: &mut Block, frames: usize, gain: f32) {
    for (output, &input) in target[..frames].iter_mut().zip(&source[..frames]) {
        *output += gain * input;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::Param;

    #[test]
    fn offline_audio_prunes_silent_edges_after_resolving_channel_widths() {
        let node = |processor, inputs: Vec<usize>, count, mode| Node {
            processor,
            inputs: inputs
                .into_iter()
                .map(|source| InputConnection {
                    source,
                    output: 0,
                    input: 0,
                })
                .collect(),
            channels: Channels {
                count,
                mode,
                speakers: true,
            },
        };
        let oscillator = Oscillator::new(
            Waveform::Sine,
            Param::new(440.0, Vec::new(), false),
            Param::new(0.0, Vec::new(), false),
            0.0,
            f64::INFINITY,
            8192.0,
        );
        let mut nodes = [
            node(Processor::Analyser, vec![1, 2, 3], 1, ChannelMode::Max),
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
            128,
            8192.0,
            &WaveTables::new(8192.0),
        )
        .ok()
        .expect("small graph should fit within the renderer budget");
        assert!(
            widths
                .into_iter()
                .map(|width| width.output.count())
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
}
