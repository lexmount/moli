//! Buffer planar ScriptProcessor input and output across render quanta.

use std::sync::Arc;

/// One callback buffer under construction, with queued and playing output.
pub struct ScriptProcessor {
    buffer_size: usize,
    input_channels: usize,
    pub(super) output_channels: usize,
    offset: usize,
    input: Vec<Vec<f32>>,
    playing: Option<Arc<[Vec<f32>]>>,
    next_output: Option<Arc<[Vec<f32>]>>,
    pub(super) completed: Option<ScriptProcessorBlock>,
}

/// The input and playback position for one audioprocess callback.
pub struct ScriptProcessorBlock {
    pub frames: usize,
    pub playback_frame: usize,
    pub input: Vec<Vec<f32>>,
    pub output_channels: usize,
}

impl ScriptProcessor {
    pub fn new(buffer_size: usize, input_channels: usize, output_channels: usize) -> Self {
        assert!(
            buffer_size > 0,
            "an audio buffer must have at least one frame"
        );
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

    pub fn frames_until_callback(&self) -> usize {
        self.buffer_size - self.offset
    }

    pub(super) fn storage_samples(&self, block_size: usize) -> usize {
        (self.input_channels + 2 * self.output_channels) * self.buffer_size
            + self.input_channels * block_size
    }

    /// Queue the current callback's output for playback after the next boundary.
    pub fn set_output(&mut self, channels: Arc<[Vec<f32>]>) {
        assert!(channels.len() <= self.output_channels);
        assert!(
            channels
                .iter()
                .all(|channel| channel.len() == self.buffer_size)
        );
        self.next_output = Some(channels);
    }

    /// Render up to the next callback boundary. The end frame is exclusive.
    /// Each supplied channel must contain at least the requested frame count.
    pub fn render(
        &mut self,
        end: usize,
        frames: usize,
        input: &[Vec<f32>],
        output: &mut [Vec<f32>],
    ) -> Option<ScriptProcessorBlock> {
        assert!(frames <= self.frames_until_callback());
        let next_offset = self.offset + frames;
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
            return Some(ScriptProcessorBlock {
                frames: self.buffer_size,
                playback_frame: end.saturating_add(self.buffer_size),
                input: std::mem::take(&mut self.input),
                output_channels: self.output_channels,
            });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_accumulates_across_quanta_and_absent_channels_are_silent() {
        let mut processor = ScriptProcessor::new(4, 2, 1);
        let mut output = [vec![-1.0; 4]];
        assert!(processor.render(1, 1, &[vec![1.0]], &mut output).is_none());
        assert_eq!(processor.frames_until_callback(), 3);
        assert_eq!(output[0], [0.0, -1.0, -1.0, -1.0]);
        let block = processor
            .render(4, 3, &[vec![2.0, 3.0, 4.0]], &mut output)
            .unwrap();
        assert_eq!(block.input, [vec![1.0, 2.0, 3.0, 4.0], vec![0.0; 4]]);
        assert_eq!(block.frames, 4);
        assert_eq!(block.output_channels, 1);
        assert_eq!(block.playback_frame, 8);
        assert_eq!(processor.frames_until_callback(), 4);
    }

    #[test]
    fn output_plays_on_the_advertised_frame_and_is_never_repeated() {
        let mut processor = ScriptProcessor::new(4, 0, 2);
        let mut output = [vec![1.0; 4], vec![1.0; 4]];
        let first = processor.render(4, 4, &[], &mut output).unwrap();
        assert!(first.input.is_empty());
        assert_eq!(output, [vec![0.0; 4], vec![0.0; 4]]);
        processor.set_output(Arc::from([vec![1.0, 2.0, 3.0, 4.0]]));
        let next = processor.render(8, 4, &[], &mut output).unwrap();
        assert_eq!(output, [vec![0.0; 4], vec![0.0; 4]]);
        assert_eq!(first.playback_frame, 8);
        assert!(processor.render(10, 2, &[], &mut output).is_none());
        assert_eq!(&output[0][..2], &[1.0, 2.0]);
        assert!(processor.render(12, 2, &[], &mut output).is_some());
        assert_eq!(&output[0][..2], &[3.0, 4.0]);
        assert_eq!(output[1], [0.0; 4]);
        assert_eq!(next.playback_frame, 12);
        assert!(processor.render(16, 4, &[], &mut output).is_some());
        assert_eq!(output, [vec![0.0; 4], vec![0.0; 4]]);
    }
}
