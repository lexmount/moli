use super::RenderError;
use super::fft::{Complex, transform};
use super::render::Block;
use std::{ops::Range, sync::Arc};

const HEAD: usize = 32;

struct Route {
    input: usize,
    impulse: usize,
    output: usize,
}

const fn route(input: usize, impulse: usize, output: usize) -> Route {
    Route {
        input,
        impulse,
        output,
    }
}

fn routes(channels: usize) -> &'static [Route] {
    const MONO: &[Route] = &[route(0, 0, 0), route(1, 0, 1)];
    const STEREO: &[Route] = &[route(0, 0, 0), route(1, 1, 1)];
    const TRUE_STEREO: &[Route] = &[
        route(0, 0, 0),
        route(0, 1, 1),
        route(1, 2, 0),
        route(1, 3, 1),
    ];
    match channels {
        1 => MONO,
        2 => STEREO,
        4 => TRUE_STEREO,
        _ => unreachable!("Convolver requires one, two or four impulse channels"),
    }
}

pub struct Convolver {
    revision: u64,
    channels: usize,
    length: usize,
    normalize: bool,
    impulse: Arc<[Vec<f32>]>,
    state: Option<Convolution>,
    tail_until: usize,
    stereo_until: usize,
}

impl Convolver {
    pub fn new(impulse: impl Into<Arc<[Vec<f32>]>>, normalize: bool, revision: u64) -> Self {
        let impulse = impulse.into();
        Self {
            revision,
            channels: impulse.len(),
            length: impulse[0].len(),
            normalize,
            impulse,
            state: None,
            tail_until: 0,
            stereo_until: 0,
        }
    }

    pub(super) fn same_impulse(&self, previous: &Self) -> bool {
        self.revision == previous.revision
    }

    pub(super) fn has_tail(&self, frame: usize) -> bool {
        frame < self.tail_until
    }

    pub(super) fn output_width(&self, input: usize) -> usize {
        let frame = self.state.as_ref().map_or(0, |state| state.end);
        if self.channels > 1 || input == 2 || frame < self.stereo_until {
            2
        } else {
            1
        }
    }

    pub(super) fn begin_quantum(&mut self, start: usize, end: usize, input: usize) -> usize {
        if input != 0 {
            let tail_until = end.saturating_add(self.length - 1);
            self.tail_until = tail_until;
            if input == 2 {
                self.stereo_until = tail_until;
            }
        }
        if self.channels > 1 || input == 2 || start < self.stereo_until {
            2
        } else {
            1
        }
    }

    pub(super) fn retained_samples(&self) -> usize {
        self.state.as_ref().map_or(0, |state| state.storage_samples)
    }

    pub(super) fn storage_samples(&self, frames: usize) -> usize {
        let raw = self.impulse.len() * self.length;
        raw + self.state.as_ref().map_or_else(
            || storage_samples(self.length.min(frames), self.channels),
            |state| state.storage_samples,
        )
    }

    pub(super) fn prepare(
        &mut self,
        frames: usize,
        rate: f64,
        work: &mut usize,
    ) -> Result<(), RenderError> {
        if self.state.is_some() {
            return Ok(());
        }
        let length = self.length.min(frames);
        let impulse = std::mem::take(&mut self.impulse);
        let scale = if self.normalize {
            spend(work, self.length * self.channels)?;
            normalization_scale(&impulse, rate)
        } else {
            1.0
        };
        let mut head = vec![[0.0; 4]; length.min(HEAD)];
        for (index, channel) in impulse.iter().enumerate() {
            for (tap, &sample) in head.iter_mut().zip(channel) {
                tap[index] = f64::from(sample) * scale;
            }
        }
        let mut partitions = Vec::new();
        for offset in partition_offsets(length) {
            let count = offset.min(length - offset);
            let mut spectra = Vec::with_capacity(self.channels);
            for channel in impulse.iter() {
                let samples = &channel[offset..offset + count];
                spend(work, count)?;
                let Some(support) = signal_support(samples, |&sample| sample != 0.0) else {
                    spectra.push(None);
                    continue;
                };
                spend(work, fft_work(offset))?;
                let mut values = vec![Complex::default(); 2 * offset];
                for (value, &sample) in values.iter_mut().zip(samples) {
                    value.re = f64::from(sample) * scale;
                }
                transform(&mut values, false);
                spectra.push(Some(Spectrum { support, values }));
            }
            if spectra.iter().any(Option::is_some) {
                partitions.push(Partition { offset, spectra });
            }
        }
        let history = partitions.last().map_or(0, |partition| partition.offset);
        self.state = Some(Convolution {
            head,
            partitions,
            history: vec![[0.0; 2]; history],
            pending: vec![[0.0; 2]; length.next_power_of_two()],
            input_fft: std::array::from_fn(|_| vec![Complex::default(); 2 * history]),
            output_fft: vec![Complex::default(); 2 * history],
            end: 0,
            storage_samples: storage_samples(length, self.channels),
        });
        Ok(())
    }

    pub(super) fn render(
        &mut self,
        start: usize,
        end: usize,
        input_width: usize,
        speakers: bool,
        output: &mut [Block],
        work: &mut usize,
    ) -> Result<(), RenderError> {
        let state = self.state.as_mut().expect("Convolution should be prepared");
        if state.end != start {
            // The graph stopped pulling this node after the previous tail had ended.
            state.history.fill([0.0; 2]);
            state.pending.fill([0.0; 2]);
        }
        let routes = routes(self.channels);
        let mask = state.pending.len() - 1;
        for (index, frame) in (start..end).enumerate() {
            let input = match input_width {
                0 => [0.0; 2],
                1 if self.channels > 1 || speakers => [output[0][index]; 2],
                1 => [output[0][index], 0.0],
                _ => [output[0][index], output[1][index]],
            };
            if input != [0.0; 2] {
                spend(work, state.head.len() * routes.len())?;
                let input = input.map(f64::from);
                for (offset, taps) in state.head.iter().enumerate() {
                    let pending = &mut state.pending[(frame + offset) & mask];
                    for route in routes {
                        pending[route.output] += input[route.input] * taps[route.impulse];
                    }
                }
            }
            let samples = std::mem::take(&mut state.pending[frame & mask]);
            for (channel, sample) in output.iter_mut().zip(samples) {
                channel[index] = sample as f32;
            }
            if !state.history.is_empty() {
                let history_index = frame & (state.history.len() - 1);
                state.history[history_index] = input;
                state.finish_partitions(frame + 1, routes, work)?;
            }
        }
        state.end = end;
        Ok(())
    }
}

struct Convolution {
    head: Vec<[f64; 4]>,
    partitions: Vec<Partition>,
    history: Vec<[f32; 2]>,
    pending: Vec<[f64; 2]>,
    input_fft: [Vec<Complex>; 2],
    output_fft: Vec<Complex>,
    end: usize,
    storage_samples: usize,
}

struct Partition {
    offset: usize,
    spectra: Vec<Option<Spectrum>>,
}

struct Spectrum {
    support: Range<usize>,
    values: Vec<Complex>,
}

impl Convolution {
    fn finish_partitions(
        &mut self,
        frame: usize,
        routes: &[Route],
        work: &mut usize,
    ) -> Result<(), RenderError> {
        // A partition starting at tap P can wait for P input frames. Its
        // overlap-add begins at the next frame, without delaying the direct head.
        for partition in &self.partitions {
            let offset = partition.offset;
            if !frame.is_multiple_of(offset) {
                break;
            }
            let first = (frame - offset) & (self.history.len() - 1);
            let history = &self.history[first..first + offset];
            let size = 2 * offset;
            let mut input_support = [None, None];
            for (index, fft) in self.input_fft.iter_mut().enumerate() {
                spend(work, offset)?;
                let Some(support) = signal_support(history, |sample| sample[index] != 0.0) else {
                    continue;
                };
                input_support[index] = Some(support);
                spend(work, fft_work(offset))?;
                let fft = &mut fft[..size];
                fft.fill(Complex::default());
                for (value, sample) in fft.iter_mut().zip(history) {
                    value.re = f64::from(sample[index]);
                }
                transform(fft, false);
            }
            let mask = self.pending.len() - 1;
            let result = &mut self.output_fft[..size];
            for channel in 0..2 {
                let mut output_support: Option<Range<usize>> = None;
                for route in routes.iter().filter(|route| route.output == channel) {
                    let (Some(input), Some(impulse)) = (
                        &input_support[route.input],
                        &partition.spectra[route.impulse],
                    ) else {
                        continue;
                    };
                    spend(work, size)?;
                    let start = input.start + impulse.support.start;
                    let end = input.end + impulse.support.end - 1;
                    if let Some(support) = &mut output_support {
                        support.start = support.start.min(start);
                        support.end = support.end.max(end);
                    } else {
                        result.fill(Complex::default());
                        output_support = Some(start..end);
                    }
                    for ((sum, input), tap) in result
                        .iter_mut()
                        .zip(&self.input_fft[route.input])
                        .zip(&impulse.values)
                    {
                        sum.re += input.re * tap.re - input.im * tap.im;
                        sum.im += input.re * tap.im + input.im * tap.re;
                    }
                }
                if let Some(support) = output_support {
                    spend(work, fft_work(offset) + support.len())?;
                    transform(result, true);
                    let scale = 1.0 / size as f64;
                    // The padding outside the linear convolution is silent even
                    // when the inverse FFT leaves rounding residue there.
                    let first = frame + support.start;
                    for (index, value) in result[support].iter().enumerate() {
                        self.pending[(first + index) & mask][channel] += value.re * scale;
                    }
                }
            }
        }
        Ok(())
    }
}

fn signal_support<T>(samples: &[T], nonzero: impl Fn(&T) -> bool) -> Option<Range<usize>> {
    let start = samples.iter().position(&nonzero)?;
    let end = samples
        .iter()
        .rposition(nonzero)
        .expect("first nonzero sample")
        + 1;
    Some(start..end)
}

pub(super) fn spend(work: &mut usize, amount: usize) -> Result<(), RenderError> {
    *work = work.checked_sub(amount).ok_or(RenderError::Capacity)?;
    Ok(())
}

fn fft_work(offset: usize) -> usize {
    offset * (2 * offset).ilog2() as usize
}

fn partition_offsets(length: usize) -> impl Iterator<Item = usize> {
    std::iter::successors(Some(HEAD), |offset| Some(2 * offset))
        .take_while(move |&offset| offset < length)
}

fn storage_samples(length: usize, channels: usize) -> usize {
    if length == 0 {
        return 0;
    }
    const COMPLEX_SAMPLES: usize = size_of::<Complex>() / size_of::<f32>();
    let largest = partition_offsets(length).last().unwrap_or(0);
    let spectra: usize = partition_offsets(length).map(|offset| 2 * offset).sum();
    // Include the direct taps, pending stereo output, input history and all FFTs.
    8 * length.min(HEAD)
        + 4 * length.next_power_of_two()
        + 2 * largest
        + COMPLEX_SAMPLES * (channels * spectra + 6 * largest)
}

fn normalization_scale(impulse: &[Vec<f32>], rate: f64) -> f64 {
    let power = impulse
        .iter()
        .flatten()
        .map(|&sample| {
            let sample = f64::from(sample);
            sample * sample
        })
        .sum::<f64>();
    let rms = (power / (impulse.len() * impulse[0].len()) as f64).sqrt();
    const MIN_POWER: f64 = 0.000125;
    let rms = if rms.is_finite() {
        rms.max(MIN_POWER)
    } else {
        MIN_POWER
    };
    let stereo = if impulse.len() == 4 { 0.5 } else { 1.0 };
    0.00125 / rms * (44_100.0 / rate) * stereo
}
