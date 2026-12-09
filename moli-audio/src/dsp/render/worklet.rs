use super::{Block, Outputs, Param};

pub struct Worklet {
    pub id: u64,
    pub(super) input_count: usize,
    output_count: usize,
    fixed_outputs: Option<Outputs>,
    names: Vec<Vec<u16>>,
    pub(super) parameters: Vec<Param>,
    pub state: WorkletState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum WorkletState {
    ActiveSource,
    InactiveSource,
    Failed,
}

impl Worklet {
    pub fn new(
        id: u64,
        input_count: usize,
        output_count: usize,
        output_channel_counts: Option<Vec<usize>>,
        parameters: Vec<(Vec<u16>, Param)>,
    ) -> Self {
        let fixed_outputs = output_channel_counts
            .map(|counts| {
                let mut end = 0;
                let ports = counts
                    .into_iter()
                    .map(|count| {
                        let start = end;
                        end += count;
                        start..end
                    })
                    .collect();
                Outputs::FixedPorts(ports)
            })
            .or_else(|| {
                (input_count != 1 || output_count != 1).then_some(Outputs::MonoPorts(output_count))
            });
        let (names, parameters) = parameters.into_iter().unzip();
        Self {
            id,
            input_count,
            output_count,
            fixed_outputs,
            names,
            parameters,
            state: WorkletState::ActiveSource,
        }
    }

    pub(super) fn output_widths(&self, input: usize) -> Outputs {
        self.fixed_outputs.clone().unwrap_or(Outputs::Bus(input))
    }

    pub(super) fn storage_samples(&self, connections: usize, input: usize, frames: usize) -> usize {
        let input_samples = self.input_count.min(connections).saturating_mul(input);
        let ports = self.input_count.saturating_add(self.output_count);
        input_samples
            .saturating_add(self.parameters.len())
            .saturating_mul(frames)
            .saturating_add(ports.saturating_mul(size_of::<Vec<Block>>() / size_of::<f32>()))
    }

    pub(super) fn process(
        &mut self,
        renderer: &mut dyn WorkletRenderer,
        clock: WorkletClock,
        frames: usize,
        inputs: Vec<Vec<Block>>,
        widths: &Outputs,
        output: &mut [Block],
    ) -> bool {
        let parameters = self
            .names
            .iter()
            .zip(&mut self.parameters)
            .map(|(name, param)| {
                let count = param.modulation_frames(frames, 0);
                let values = if count == 1
                    || param
                        .next_change()
                        .is_none_or(|frame| frame >= clock.frame + frames)
                {
                    vec![param.computed_value()]
                } else {
                    let mut values = (clock.frame..clock.frame + count)
                        .map(|frame| param.at(frame))
                        .collect::<Vec<_>>();
                    if values
                        .iter()
                        .all(|sample| sample.to_bits() == values[0].to_bits())
                    {
                        values.truncate(1);
                    }
                    values
                };
                (name.clone(), values)
            })
            .collect();
        let quantum = WorkletQuantum {
            clock,
            frames,
            inputs,
            output_channels: (0..self.output_count)
                .map(|port| widths.port(port).len())
                .collect(),
            parameters,
        };
        let Some(rendered) = renderer.process(self.id, quantum) else {
            self.state = WorkletState::Failed;
            return false;
        };
        self.state = if rendered.active_source {
            WorkletState::ActiveSource
        } else {
            WorkletState::InactiveSource
        };
        for (target, channel) in output.iter_mut().zip(rendered.channels) {
            target.copy_from_slice(&channel);
        }
        true
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WorkletClock {
    pub frame: usize,
    pub sample_rate: f64,
}

#[derive(Debug)]
pub struct WorkletQuantum {
    pub clock: WorkletClock,
    pub frames: usize,
    pub inputs: Vec<Vec<Vec<f32>>>,
    pub output_channels: Vec<usize>,
    pub parameters: Vec<(Vec<u16>, Vec<f32>)>,
}

pub struct WorkletOutput {
    pub active_source: bool,
    pub channels: Vec<Vec<f32>>,
}

pub trait WorkletRenderer {
    fn process(&mut self, id: u64, quantum: WorkletQuantum) -> Option<WorkletOutput>;
    fn finish_quantum(&mut self, clock: WorkletClock) -> bool;
}
