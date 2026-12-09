use super::render::Block;
use std::sync::Arc;

pub struct ScriptProcessor {
    buffer_size: usize,
    input_channels: usize,
    pub(super) output_channels: usize,
    offset: usize,
    input: Vec<Block>,
    playing: Option<Arc<[Block]>>,
    next_output: Option<Arc<[Block]>>,
    pub(super) completed: Option<ScriptProcessorBlock>,
}

pub struct ScriptProcessorBlock {
    pub frames: usize,
    pub playback_frame: usize,
    pub input: Vec<Vec<f32>>,
    pub output_channels: usize,
}

impl ScriptProcessor {
    pub fn new(buffer_size: usize, input_channels: usize, output_channels: usize) -> Self {
        Self {
            buffer_size,
            input_channels,
            output_channels,
            offset: 0,
            input: Vec::new(),
            playing: None,
            next_output: None,
            completed: None,
        }
    }

    pub(super) fn frames_until_callback(&self) -> usize {
        self.buffer_size - self.offset
    }

    pub(super) fn storage_samples(&self, block_size: usize) -> usize {
        (self.input_channels + 2 * self.output_channels) * self.buffer_size
            + self.input_channels * block_size
    }

    pub(super) fn set_output(&mut self, channels: Arc<[Block]>) {
        self.next_output = Some(channels);
    }

    pub(super) fn render(
        &mut self,
        end: usize,
        frames: usize,
        input: &[Block],
        output: &mut [Block],
    ) {
        let next_offset = self.offset + frames;
        debug_assert!(next_offset <= self.buffer_size);
        self.input
            .resize_with(self.input_channels, || vec![0.0; self.buffer_size]);
        for (index, channel) in self.input.iter_mut().enumerate() {
            let samples = &mut channel[self.offset..next_offset];
            if let Some(input) = input.get(index) {
                samples.copy_from_slice(&input[..frames]);
            } else {
                samples.fill(0.0);
            }
        }
        for (index, channel) in output.iter_mut().enumerate() {
            let samples = &mut channel[..frames];
            if let Some(played) = self.playing.as_ref().and_then(|output| output.get(index)) {
                samples.copy_from_slice(&played[self.offset..next_offset]);
            } else {
                samples.fill(0.0);
            }
        }
        self.offset = next_offset;
        if self.offset == self.buffer_size {
            self.offset = 0;
            // The just-completed input block plays after the next block already
            // queued for output. Start playback with two blocks of silence.
            self.playing = self.next_output.take();
            self.completed = Some(ScriptProcessorBlock {
                frames: self.buffer_size,
                playback_frame: end.saturating_add(self.buffer_size),
                input: std::mem::take(&mut self.input),
                output_channels: self.output_channels,
            });
        }
    }
}
