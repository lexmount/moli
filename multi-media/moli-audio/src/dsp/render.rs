use super::panner::{equal_power_gains, pan_channels};
use super::{Compressor, MAX_FFT_SIZE, Oscillator, Param, oscillator::WaveTables};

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
    Gain(Box<Param>),
    BufferSource(Box<super::BufferSource>),
    Oscillator(Box<Oscillator>),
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

impl Processor {
    fn begin_quantum(&mut self, start: usize, end: usize) {
        let parameters: &mut [Param] = match self {
            Self::BufferSource(source) => {
                source.begin_quantum(start, end);
                return;
            }
            Self::Oscillator(node) => &mut node.parameters,
            Self::Biquad(node) => &mut node.parameters,
            Self::Compressor(node) => &mut node.parameters,
            Self::Gain(param) | Self::StereoPanner(param) => std::slice::from_mut(param.as_mut()),
            Self::Panner(node) => &mut node.parameters,
            Self::Silent
            | Self::Iir(_)
            | Self::Analyser
            | Self::Destination
            | Self::WaveShaper(_)
            | Self::Unsupported { .. } => return,
        };
        Param::sample_quantum(parameters, start);
    }
}

pub struct Node {
    pub inputs: Vec<usize>,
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
    output: usize,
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
    let (active, widths, mut remaining_work) = prepare(
        &mut nodes,
        &order,
        &cyclic,
        output_samples,
        frames.processing,
        rate,
        &mut wave_tables,
    )?;
    let byte_length = frames.output * SAMPLE_BYTES;
    let mut channels = Vec::with_capacity(widths[destination].output);
    for _ in 0..widths[destination].output {
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(byte_length)
            .map_err(|_| RenderError::Capacity)?;
        bytes.resize(byte_length, 0);
        channels.push(bytes);
    }
    let order: Vec<_> = order.into_iter().filter(|&id| active[id]).collect();
    let mut buffers: Vec<Vec<[f32; BLOCK]>> = active
        .iter()
        .zip(&widths)
        .map(|(&active, width)| vec![[0.0; BLOCK]; if active { width.output } else { 0 }])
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
            let input_width = widths[id].input;
            for channel in &mut buffers[id] {
                channel[..block_length].fill(0.0);
            }
            for &input in &node.inputs {
                let [source, target] = buffers
                    .get_disjoint_mut([input, id])
                    .expect("active nodes must form a directed acyclic graph");
                mix(
                    source,
                    &mut target[..input_width],
                    block_length,
                    node.channels.speakers,
                );
            }
            if quantum_offset == 0 {
                node.processor.begin_quantum(start, start + frames.quantum);
            }
            let buffer = &mut buffers[id];
            match &mut node.processor {
                Processor::Gain(gain) => {
                    apply_gain(gain, start, end, buffer);
                }
                Processor::BufferSource(source) => {
                    source.render(start, block_length, buffer);
                }
                Processor::Oscillator(oscillator) => {
                    oscillator.render(
                        start,
                        &mut buffer[0][..block_length],
                        &mut wave_tables,
                        &mut remaining_work,
                    )?;
                }
                Processor::Compressor(compressor) => {
                    compressor.render(block_length, &mut buffer[..input_width], rate);
                    if let (1, [left, right]) = (input_width, buffer.as_mut_slice()) {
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
                    panner.render(start, end, input_width, buffer);
                }
                Processor::StereoPanner(pan) => {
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
        duration: frames.processing as f64 / rate,
        channels,
        observations,
    })
}

impl Node {
    fn channel_widths(&self, input_width: usize) -> ChannelWidths {
        let input = match self.processor {
            Processor::BufferSource(ref source) => source.channel_count(),
            Processor::Oscillator(_) | Processor::Silent => 1,
            _ => self.channels.mix_width(input_width),
        };
        // These processors have stereo output even when their input is mono.
        let output = if matches!(
            self.processor,
            Processor::Compressor(_) | Processor::StereoPanner(_) | Processor::Panner(_)
        ) {
            2
        } else {
            input
        };
        ChannelWidths { input, output }
    }
}

fn prepare(
    nodes: &mut [Node],
    order: &[usize],
    cyclic: &[bool],
    output_samples: usize,
    processing_length: usize,
    rate: f64,
    wave_tables: &mut WaveTables,
) -> Result<(Vec<bool>, Vec<ChannelWidths>, usize), RenderError> {
    let mut active = vec![false; nodes.len()];
    let mut widths = vec![
        ChannelWidths {
            input: 1,
            output: 1
        };
        nodes.len()
    ];
    let mut storage_samples = output_samples;
    let mut work_per_frame = 0usize;
    for &id in order {
        let node = &mut nodes[id];
        // Cycles have no implemented delay node to break the feedback path.
        if cyclic[id] {
            continue;
        }
        let input_width = node
            .inputs
            .iter()
            .map(|&input| widths[input].output)
            .max()
            .unwrap_or(1);
        widths[id] = node.channel_widths(input_width);
        let ChannelWidths { input, output } = widths[id];
        // Connected silence still affects mixing format. Prune those edges
        // once widths have been negotiated, so only budgeted edges are mixed.
        node.inputs.retain(|&input| active[input]);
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
            continue;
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
                wave_tables.reserve(oscillator.waveform());
                work_per_frame =
                    work_per_frame.saturating_add(oscillator.additional_work_per_frame());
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
    storage_samples = storage_samples.saturating_add(wave_tables.max_samples());
    if storage_samples > MAX_PCM_BYTES / size_of::<f32>() {
        return Err(RenderError::Capacity);
    }
    let remaining_work = MAX_SAMPLE_OPERATIONS
        .checked_sub(processing_length.saturating_mul(work_per_frame))
        .ok_or(RenderError::Capacity)?;
    Ok((active, widths, remaining_work))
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
            if let Some(&next) = inputs.next() {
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
        for &input in &node.inputs {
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

pub(super) fn apply_gain(gain: &mut Param, start: usize, end: usize, output: &mut [Block]) {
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
            let mut pan = Param::new(position, Vec::new(), false);
            let mut output = [[2.0; BLOCK], [3.0; BLOCK]];
            apply_stereo_pan(&mut pan, 0, 1, channels, &mut output);
            assert_eq!([output[0][0], output[1][0]], expected);
            assert_eq!([output[0][1], output[1][1]], [2.0, 3.0]);
        }
    }

    #[test]
    fn offline_feedback_marks_only_members_and_self_loops_in_deep_graphs() {
        let mut nodes: Vec<_> = (0usize..8192)
            .map(|id| Node {
                inputs: ((id + 1 < 8192).then_some(id + 1)).into_iter().collect(),
                channels: Channels {
                    count: 1,
                    mode: ChannelMode::Max,
                    speakers: false,
                },
                processor: Processor::Analyser,
            })
            .collect();
        nodes[4].inputs.push(2);
        nodes[8].inputs.push(8);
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
            Param::new(440.0, Vec::new(), false),
            Param::new(0.0, Vec::new(), false),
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
    fn compressor_controls_change_together_at_the_next_quantum() {
        let values = [-12., 3., 4., 0.1, 0.2];
        let controls = values.map(|v| Param::new(v, vec![(3, v * 2.)], true));
        let mut processor = Processor::Compressor(Box::new(Compressor::new(controls)));
        for (frame, expected) in [(0, values), (8, values.map(|v| v * 2.))] {
            processor.begin_quantum(frame, frame + 8);
            let Processor::Compressor(compressor) = &mut processor else {
                unreachable!()
            };
            assert_eq!(compressor.parameter_values(), expected);
            for (p, value) in compressor.parameters.iter_mut().zip(expected) {
                assert_eq!(p.at(frame + 7), value);
            }
        }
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
            assert_eq!((widths.input, widths.output), (expected, expected));
        }
        node.channels.mode = ChannelMode::ClampedMax;
        node.processor = Processor::StereoPanner(Box::new(Param::new(0.0, Vec::new(), false)));
        let widths = node.channel_widths(1);
        assert_eq!((widths.input, widths.output), (1, 2));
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
        let (active, widths, _) = prepare(
            &mut nodes,
            &[1, 2, 3, 0],
            &[false; 4],
            0,
            128,
            8192.0,
            &mut WaveTables::new(8192.0),
        )
        .ok()
        .expect("small graph should fit within the renderer budget");
        assert!(
            widths
                .into_iter()
                .map(|width| width.output)
                .eq([2, 1, 1, 2])
        );
        assert_eq!(active, [true, true, false, false]);
        assert_eq!(nodes[0].inputs, [1]);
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
