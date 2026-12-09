//! Realtime stereo rendering. Only owned PCM, DSP state and completion
//! notifications cross to the device thread. The embedder supplies the device.

use super::{BufferSource, Compressor, Param, format::DEFAULT_RENDER_QUANTUM, render::apply_gain};
use crate::{output, pcm};
use fft_convolver::TwoStageFFTConvolver;
use parking_lot::Mutex;
use std::{collections::HashMap, sync::Arc, time::Instant};

const BLOCK: usize = DEFAULT_RENDER_QUANTUM as usize;
type Stereo = [[f32; BLOCK]; 2];
pub type Completion = Box<dyn FnOnce() + Send>;

pub enum Processor {
    Source(Box<BufferSource>, Option<Completion>),
    Gain(Box<Param>),
    Compressor(Box<Compressor>),
    Convolver(Box<[TwoStageFFTConvolver<f32>; 2]>, usize),
    Tail(usize, Option<Completion>),
    Destination,
    Silent,
}

impl Processor {
    pub fn convolver(mut ir: Arc<[Vec<f32>]>, normalize: bool, rate: f64) -> Self {
        if !matches!(ir.len(), 1 | 2) || ir[0].is_empty() {
            return Self::Silent;
        }
        if normalize {
            let power = ir
                .iter()
                .flatten()
                .map(|&s| f64::from(s).powi(2))
                .sum::<f64>()
                / (ir.len() * ir[0].len()) as f64;
            let gain = (0.00125 * 44100.0 / rate / power.sqrt().max(0.000125)) as f32;
            for sample in Arc::make_mut(&mut ir).iter_mut().flatten() {
                *sample *= gain;
            }
        }
        let mut filters: Box<[TwoStageFFTConvolver<f32>; 2]> = Box::default();
        for (i, filter) in filters.iter_mut().enumerate() {
            if filter.init_default(BLOCK, &ir[i % ir.len()]).is_err() {
                return Self::Silent;
            }
        }
        Self::Convolver(filters, ir[0].len() - 1)
    }

    fn process(&mut self, block: &mut Stereo, frame: usize, rate: f64) {
        let end = frame + BLOCK;
        match self {
            Self::Source(source, notify) => {
                source.begin_quantum(frame, end);
                source.render(frame, BLOCK, block);
                if source.channel_count() == 1 {
                    block[1] = block[0];
                }
                if source.ended_at(end).is_some()
                    && let Some(done) = notify.take()
                {
                    done();
                }
            }
            Self::Gain(gain) => {
                gain.begin_quantum(frame);
                apply_gain(gain, frame, end, block);
            }
            Self::Compressor(compressor) => {
                compressor.begin_quantum(frame);
                compressor.render(BLOCK, block, rate);
            }
            Self::Convolver(filters, _) => {
                for (filter, channel) in filters.iter_mut().zip(block) {
                    let input = *channel;
                    if filter.process(&input, channel).is_err() {
                        channel.fill(0.0);
                    }
                }
            }
            Self::Tail(remaining, notify) => {
                *remaining = remaining.saturating_sub(BLOCK);
                if *remaining == 0
                    && let Some(done) = notify.take()
                {
                    done();
                }
            }
            Self::Destination => {}
            Self::Silent => block.fill([0.0; BLOCK]),
        }
    }
}

/// Edges use indices into the new graph. Stable IDs preserve source cursors,
/// compression envelopes and convolution tails across routing changes.
pub struct Route {
    pub id: u64,
    pub outputs: Vec<usize>,
    pub processor: Option<Processor>,
}

#[derive(Default)]
struct Graph {
    routes: Vec<Route>,
    order: Vec<usize>,
    blocks: Vec<Stereo>,
}

impl Graph {
    fn tail_frames(&self, source: usize, rate: f64) -> usize {
        let mut tails = vec![0; self.routes.len()];
        for &i in self.order.iter().rev() {
            let route = &self.routes[i];
            let delay = match route.processor {
                Some(Processor::Compressor(_)) => Compressor::delay_frames(rate),
                Some(Processor::Convolver(_, frames)) => frames,
                _ => 0,
            };
            tails[i] = delay + route.outputs.iter().map(|&j| tails[j]).max().unwrap_or(0);
        }
        tails[source]
    }

    fn new(routes: Vec<Route>) -> Self {
        let mut incoming = vec![0usize; routes.len()];
        for route in &routes {
            for &index in &route.outputs {
                incoming[index] += 1;
            }
        }
        let mut order: Vec<_> = (0..routes.len()).filter(|&i| incoming[i] == 0).collect();
        let mut cursor = 0;
        // Process each shared bus once, only after all its inputs contributed.
        // A feedback loop without a DelayNode cannot generate output.
        while let Some(&i) = order.get(cursor) {
            for &j in &routes[i].outputs {
                incoming[j] -= 1;
                if incoming[j] == 0 {
                    order.push(j);
                }
            }
            cursor += 1;
        }
        Self {
            blocks: vec![[[0.0; BLOCK]; 2]; routes.len()],
            routes,
            order,
        }
    }

    fn render(&mut self, frame: usize, rate: f64, output: &mut Stereo) {
        output.fill([0.0; BLOCK]);
        self.blocks.fill([[0.0; BLOCK]; 2]);
        for &i in &self.order {
            let route = &mut self.routes[i];
            let Some(processor) = &mut route.processor else {
                continue;
            };
            processor.process(&mut self.blocks[i], frame, rate);
            if matches!(processor, Processor::Destination) {
                *output = self.blocks[i];
            }
            for &j in &route.outputs {
                let Ok([input, bus]) = self.blocks.get_disjoint_mut([i, j]) else {
                    continue;
                };
                for (to, from) in bus.as_flattened_mut().iter_mut().zip(input.as_flattened()) {
                    *to += from;
                }
            }
        }
    }
}

struct Context {
    graph: Graph,
    rate: f64,
    frame: usize,
    running: bool,
    // The graph renders fixed-size quanta at the context rate, irrespective
    // of the device's sample rate or how many frames its callback requests.
    block: Stereo,
    next: usize,
    previous: [f32; 2],
    phase: f64,
}

impl Context {
    fn peek(&mut self) -> [f32; 2] {
        if self.next == BLOCK {
            self.graph.render(self.frame, self.rate, &mut self.block);
            self.frame += BLOCK;
            self.next = 0;
        }
        [self.block[0][self.next], self.block[1][self.next]]
    }
}

impl output::Source for Mutex<Context> {
    fn is_web_audio(&self) -> bool {
        true
    }

    fn mix(&self, frames: &mut [[f32; 2]], rate: u32, _start: Instant) {
        let Some(mut context) = self.try_lock() else {
            return;
        };
        if !context.running {
            return;
        }
        let step = context.rate / f64::from(rate);
        for frame in frames {
            // Keep the fractional position and any unconsumed quantum across
            // callbacks. Only render lookahead when interpolating.
            while context.phase >= 1.0 {
                context.previous = context.peek();
                context.next += 1;
                context.phase -= 1.0;
            }
            let mut sample = context.previous;
            if context.phase > 0.0 {
                let next = context.peek();
                for (value, following) in sample.iter_mut().zip(next) {
                    *value = pcm::interpolate(*value, following, context.phase);
                }
            }
            output::add(frame, sample);
            context.phase += step;
        }
    }
}

pub struct Player {
    context: Arc<Mutex<Context>>,
    indices: HashMap<u64, usize>,
    stream: Option<output::Stream>,
    idle_since: Option<Instant>,
}

impl Player {
    pub fn new(rate: f64) -> Self {
        Self {
            context: Arc::new(Mutex::new(Context {
                graph: Graph::default(),
                frame: 0,
                rate,
                running: true,
                block: [[0.0; BLOCK]; 2],
                next: BLOCK,
                previous: [0.0; 2],
                phase: 1.0,
            })),
            stream: None,
            indices: HashMap::new(),
            idle_since: Some(Instant::now()),
        }
    }

    pub fn time(&self) -> f64 {
        let context = self.context.lock();
        context.frame as f64 / context.rate
            + self
                .idle_since
                .map_or(0.0, |since| since.elapsed().as_secs_f64())
    }

    pub fn set_running(&mut self, running: bool) -> bool {
        self.context.lock().running = running;
        self.update_output()
    }

    fn update_output(&mut self) -> bool {
        let mut context = self.context.lock();
        let empty = self.indices.is_empty();
        if context.running && empty {
            self.idle_since.get_or_insert_with(Instant::now);
        } else if let Some(since) = self.idle_since.take() {
            context.frame += (since.elapsed().as_secs_f64() * context.rate) as usize;
        }
        let active = context.running && !empty;
        drop(context);
        if !active {
            self.stream = None;
        } else if self.stream.is_none() {
            self.stream = output::Stream::connect(self.context.clone());
            if self.stream.is_none() {
                // The embedder or device is unavailable. Drop pending
                // notifications and PCM instead of retaining a silent graph.
                self.indices.clear();
                self.context.lock().graph = Graph::default();
                self.idle_since = Some(Instant::now());
                return false;
            }
        }
        true
    }

    pub fn contains(&self, id: u64) -> bool {
        self.indices.contains_key(&id)
    }

    pub fn stop(&self, id: u64, time: f64) {
        if let Some(&index) = self.indices.get(&id) {
            let mut context = self.context.lock();
            let rate = context.rate;
            if let Some(Processor::Source(source, _)) = &mut context.graph.routes[index].processor {
                source.set_stop(time, rate);
            }
        }
    }

    /// A source fires ended immediately, but downstream reverb and compressor
    /// lookahead still need silent input. Count output frames, so suspension
    /// also pauses the tail.
    pub fn drain(&self, id: u64, register: impl FnOnce() -> Option<Completion>) -> bool {
        let Some(&index) = self.indices.get(&id) else {
            return false;
        };
        let context = self.context.lock();
        let frames = context.graph.tail_frames(index, context.rate);
        drop(context);
        if frames == 0 {
            return false;
        }
        let Some(done) = register() else {
            return false;
        };
        self.context.lock().graph.routes[index].processor =
            Some(Processor::Tail(frames, Some(done)));
        true
    }

    pub fn update(&mut self, routes: Vec<Route>) -> bool {
        let mut graph = Graph::new(routes);
        let indices = graph
            .routes
            .iter()
            .enumerate()
            .map(|(i, node)| (node.id, i))
            .collect();
        let mut context = self.context.lock();
        for route in &mut graph.routes {
            if route.processor.is_none()
                && let Some(&index) = self.indices.get(&route.id)
            {
                route.processor = context.graph.routes[index].processor.take();
            }
        }
        std::mem::swap(&mut context.graph, &mut graph);
        if context.graph.routes.is_empty() {
            context.next = BLOCK;
            context.phase = 1.0;
        }
        drop(context);
        self.indices = indices;
        self.update_output()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{BufferSourceOptions, BufferSourceSchedule};
    use crate::output::Source;

    #[test]
    fn media_only_output_rejects_web_audio_streams() {
        output::install_output(output::OutputMode::MediaOnly, |_| Some(Box::new(())));
        let player = Player::new(48_000.0);
        assert!(output::Stream::connect(player.context).is_none());
    }

    #[test]
    fn realtime_resampling_carries_fractional_positions_across_quanta_and_callbacks() {
        let rate = 24_000.0;
        let player = Player::new(rate);
        let source = BufferSource::new(
            vec![vec![0.0, 0.5, 1.0, 0.5]],
            [1.0, 0.0]
                .map(|value| Param::new(value, value, Vec::new(), rate, f64::MIN..=f64::MAX, true)),
            BufferSourceOptions {
                has_buffer: true,
                schedule: BufferSourceSchedule::new(0.0, f64::INFINITY, rate),
                sample_rate: rate,
                context_rate: rate,
                offset: 0.0,
                duration: f64::INFINITY,
                loop_points: Some((0.0, 4.0 / rate)),
            },
        );
        player.context.lock().graph = Graph::new(vec![
            Route {
                id: 1,
                outputs: vec![1],
                processor: Some(Processor::Source(Box::new(source), None)),
            },
            Route {
                id: 2,
                outputs: vec![],
                processor: Some(Processor::Destination),
            },
        ]);
        let mut frames = [[0.0; 2]; 512];
        for chunk in frames.chunks_mut(37) {
            player.context.mix(chunk, 48_000, Instant::now());
        }
        let expected = [0.0, 0.25, 0.5, 0.75, 1.0, 0.75, 0.5, 0.25];
        for (frame, value) in frames.iter().zip(expected.into_iter().cycle()) {
            assert_eq!(*frame, [value; 2]);
        }
    }
}
