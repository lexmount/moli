//! Realtime stereo rendering. Only owned PCM, DSP state and completion
//! notifications cross to the device thread. The embedder supplies the device.

use super::{BufferSource, Compressor, Param, format::DEFAULT_RENDER_QUANTUM, render::apply_gain};
use fft_convolver::TwoStageFFTConvolver;
use parking_lot::Mutex;
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
    time::Instant,
};

const BLOCK: usize = DEFAULT_RENDER_QUANTUM as usize;
type Stereo = [[f32; BLOCK]; 2];
pub type Completion = Box<dyn FnOnce() + Send>;
pub type OpenDevice = fn(u32, Output) -> Option<Box<dyn Device>>;
static OPEN: OnceLock<OpenDevice> = OnceLock::new();

pub trait Device {
    fn set_playing(&self, playing: bool);
}

/// Register once at desktop startup. Linking the renderer into other programs
/// never opens the system output or changes the machine's audio configuration.
pub fn install_output(open: OpenDevice) {
    let _ = OPEN.set(open);
}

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
    pub fn convolver(mut ir: Vec<Vec<f32>>, normalize: bool, rate: f64) -> Self {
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
            for sample in ir.iter_mut().flatten() {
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
                let count = source.begin_quantum(frame, end);
                source.render(frame, BLOCK, block);
                if count == 1 {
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

struct Mixer {
    graph: Graph,
    rate: f64,
    frame: usize,
    running: bool,
}

/// The device may request a non-integral number of Web Audio render quanta.
pub struct Output {
    mixer: Arc<Mutex<Mixer>>,
    block: Stereo,
    next: usize,
}

impl Output {
    pub fn render(&mut self, interleaved: &mut [f32]) {
        interleaved.fill(0.0);
        let Some(mut mixer) = self.mixer.try_lock() else {
            return;
        };
        if !mixer.running {
            return;
        }
        for pair in interleaved.as_chunks_mut::<2>().0 {
            if self.next == BLOCK {
                let Mixer {
                    graph, frame, rate, ..
                } = &mut *mixer;
                graph.render(*frame, *rate, &mut self.block);
                *frame += BLOCK;
                self.next = 0;
            }
            for (out, plane) in pair.iter_mut().zip(&self.block) {
                let value = plane[self.next];
                if value.is_finite() {
                    *out = value.clamp(-1.0, 1.0);
                }
            }
            self.next += 1;
        }
    }
}

pub struct Player {
    mixer: Arc<Mutex<Mixer>>,
    indices: HashMap<u64, usize>,
    device: Option<Box<dyn Device>>,
    idle_since: Option<Instant>,
}

impl Player {
    pub fn new(rate: f64) -> Self {
        Self {
            mixer: Arc::new(Mutex::new(Mixer {
                graph: Graph::default(),
                frame: 0,
                rate,
                running: true,
            })),
            device: None,
            indices: HashMap::new(),
            idle_since: Some(Instant::now()),
        }
    }

    pub fn time(&self) -> f64 {
        let mixer = self.mixer.lock();
        mixer.frame as f64 / mixer.rate
            + self
                .idle_since
                .map_or(0.0, |since| since.elapsed().as_secs_f64())
    }

    pub fn set_running(&mut self, running: bool) {
        let mut mixer = self.mixer.lock();
        if mixer.running == running {
            return;
        }
        mixer.running = running;
        if let Some(since) = self.idle_since.take() {
            mixer.frame += (since.elapsed().as_secs_f64() * mixer.rate) as usize;
        }
        drop(mixer);
        if let Some(device) = &self.device {
            device.set_playing(running);
        } else if running {
            self.idle_since = Some(Instant::now());
        }
    }

    pub fn contains(&self, id: u64) -> bool {
        self.indices.contains_key(&id)
    }

    pub fn stop(&self, id: u64, time: f64) {
        if let Some(&index) = self.indices.get(&id) {
            let mut mixer = self.mixer.lock();
            let rate = mixer.rate;
            if let Some(Processor::Source(source, _)) = &mut mixer.graph.routes[index].processor {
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
        let mixer = self.mixer.lock();
        let frames = mixer.graph.tail_frames(index, mixer.rate);
        drop(mixer);
        if frames == 0 {
            return false;
        }
        let Some(done) = register() else {
            return false;
        };
        self.mixer.lock().graph.routes[index].processor = Some(Processor::Tail(frames, Some(done)));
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
        let mut mixer = self.mixer.lock();
        for route in &mut graph.routes {
            if route.processor.is_none()
                && let Some(&index) = self.indices.get(&route.id)
            {
                route.processor = mixer.graph.routes[index].processor.take();
            }
        }
        std::mem::swap(&mut mixer.graph, &mut graph);
        let running = mixer.running;
        let rate = mixer.rate;
        drop(mixer);
        self.indices = indices;
        if self.indices.is_empty() {
            if let Some(device) = self.device.take() {
                device.set_playing(false);
                self.idle_since = running.then(Instant::now);
            }
        } else if self.device.is_none() {
            let output = Output {
                mixer: self.mixer.clone(),
                block: [[0.0; BLOCK]; 2],
                next: BLOCK,
            };
            if let Some(device) = OPEN
                .get()
                .and_then(|open| open(rate.round() as u32, output))
            {
                if let Some(since) = self.idle_since.take() {
                    self.mixer.lock().frame += (since.elapsed().as_secs_f64() * rate) as usize;
                }
                device.set_playing(running);
                self.device = Some(device);
            } else {
                // No embedder or device. Release pending completions and PCM.
                self.indices.clear();
                self.mixer.lock().graph = Graph::default();
                return false;
            }
        }
        true
    }
}
