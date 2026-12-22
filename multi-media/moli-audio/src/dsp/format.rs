//! Format limits for offline rendering, sample buffers and callback blocks.

use super::ScriptProcessor;

pub const MAX_CHANNEL_COUNT: u32 = 32;
pub const DEFAULT_RENDER_QUANTUM: u32 = 128;

pub fn supported(channels: u32, length: u32, sample_rate: f32) -> bool {
    (1..=MAX_CHANNEL_COUNT).contains(&channels)
        && length != 0
        && (3000.0..=768000.0).contains(&sample_rate)
}

/// Bound an explicit render quantum to six seconds at the context sample rate.
pub fn render_quantum(sample_rate: f32, requested: Option<u32>) -> Option<u32> {
    let frames = requested.unwrap_or(DEFAULT_RENDER_QUANTUM);
    let maximum = (6.0 * f64::from(sample_rate)).floor() as u32;
    (1..=maximum).contains(&frames).then_some(frames)
}

/// Failure categories for BaseAudioContext.createScriptProcessor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScriptProcessorError {
    IndexSize,
    NotSupported,
}

/// Resolve the Web Audio defaults before constructing the native block processor.
/// A callback buffer must contain a whole number of render quanta.
pub fn script_processor(
    buffer_size: u32,
    input_channels: u32,
    output_channels: u32,
    quantum: u32,
) -> Result<ScriptProcessor, ScriptProcessorError> {
    let size = script_processor_size(buffer_size, input_channels, output_channels, quantum)?;
    Ok(ScriptProcessor::new(
        size as usize,
        input_channels as usize,
        output_channels as usize,
    ))
}

/// Validate constructor arguments without creating audio graph state.
pub fn script_processor_size(
    buffer_size: u32,
    input_channels: u32,
    output_channels: u32,
    quantum: u32,
) -> Result<u32, ScriptProcessorError> {
    const DEFAULT_BUFFER_SIZE: u32 = 2048;
    const MAX_BUFFER_SIZE: u32 = 16384;
    if (buffer_size != 0
        && (!(256..=MAX_BUFFER_SIZE).contains(&buffer_size) || !buffer_size.is_power_of_two()))
        || (input_channels == 0 && output_channels == 0)
    {
        return Err(ScriptProcessorError::IndexSize);
    }
    let size = if buffer_size == 0 {
        DEFAULT_BUFFER_SIZE.max(quantum)
    } else {
        buffer_size
    };
    if input_channels > MAX_CHANNEL_COUNT
        || output_channels > MAX_CHANNEL_COUNT
        || size > MAX_BUFFER_SIZE
        || !size.is_power_of_two()
        || quantum == 0
        || !size.is_multiple_of(quantum)
    {
        return Err(ScriptProcessorError::NotSupported);
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_quantum_respects_the_sample_rate_and_default() {
        assert_eq!(render_quantum(48000.0, None), Some(128));
        assert_eq!(render_quantum(3000.25, Some(0)), None);
        assert_eq!(render_quantum(3000.25, Some(18001)), Some(18001));
        assert_eq!(render_quantum(3000.25, Some(18002)), None);
    }

    #[test]
    fn script_processor_chooses_whole_quanta_and_preserves_channel_direction() {
        for (requested, quantum, expected) in [
            (0, 128, 2048),
            (0, 4096, 4096),
            (256, 128, 256),
            (16384, 1024, 16384),
        ] {
            let mut processor = script_processor(requested, 1, 0, quantum).unwrap();
            assert_eq!(processor.frames_until_callback(), expected);
            let block = processor
                .render(expected, expected, &[vec![0.25; expected]], &mut [])
                .unwrap();
            assert_eq!(block.output_channels, 0);
            assert_eq!(block.input, [vec![0.25; expected]]);
            assert_eq!(block.playback_frame, 2 * expected);
        }
        let mut source = script_processor(256, 0, 2, 128).unwrap();
        let mut output = [vec![1.0; 256], vec![1.0; 256]];
        let block = source.render(256, 256, &[], &mut output).unwrap();
        assert_eq!(block.output_channels, 2);
        assert!(block.input.is_empty());
        assert!(output.iter().flatten().all(|sample| *sample == 0.0));
    }
    #[test]
    fn script_processor_rejects_invalid_size_before_unsupported_graph_shape() {
        use ScriptProcessorError::*;
        for size in [1, 128, 257, 32768] {
            assert_eq!(script_processor(size, 33, 1, 128).err(), Some(IndexSize));
        }
        assert_eq!(script_processor(256, 0, 0, 128).err(), Some(IndexSize));
        for (size, inputs, outputs, quantum) in [
            (0, 33, 1, 128),
            (0, 1, 33, 128),
            (256, 1, 0, 512),
            (0, 1, 1, 384),
            (0, 1, 1, 0),
            (0, 1, 1, 32768),
        ] {
            assert_eq!(
                script_processor(size, inputs, outputs, quantum).err(),
                Some(NotSupported)
            );
        }
    }

    #[test]
    fn script_processor_size_matches_allocated_frames_and_constructor_errors() {
        use ScriptProcessorError::{IndexSize, NotSupported};
        for (request, inputs, outputs, quantum, expected) in [
            (0, 0, 1, 128, Ok(2048)),
            (0, 1, 0, 4096, Ok(4096)),
            (16384, 1, 2, 8192, Ok(16384)),
            (128, 33, 1, 0, Err(IndexSize)),
            (0, 0, 0, 128, Err(IndexSize)),
            (256, 1, 1, 192, Err(NotSupported)),
            (0, 1, 1, 0, Err(NotSupported)),
            (0, 33, 1, 128, Err(NotSupported)),
        ] {
            assert_eq!(
                script_processor_size(request, inputs, outputs, quantum),
                expected
            );
            let actual = script_processor(request, inputs, outputs, quantum)
                .map(|node| node.frames_until_callback() as u32);
            assert_eq!(actual, expected);
        }
    }
}
