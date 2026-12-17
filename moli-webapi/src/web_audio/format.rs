//! Format limits shared by bounded offline contexts and AudioBuffer storage.

use super::*;

pub const MAX_CHANNEL_COUNT: u32 = 32;

pub fn validate(
    scope: &mut v8::PinScope<'_, '_>,
    channels: u32,
    length: u32,
    sample_rate: f32,
) -> bool {
    // Web Audio 1.1's supported sample-rate range also applies to buffers.
    if !(1..=MAX_CHANNEL_COUNT).contains(&channels)
        || length == 0
        || !(3000.0..=768000.0).contains(&sample_rate)
    {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "Unsupported audio channel count, length or sample rate.",
        );
        return false;
    }
    true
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
) -> Result<dsp::ScriptProcessor, ScriptProcessorError> {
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
    Ok(dsp::ScriptProcessor::new(
        size as usize,
        input_channels as usize,
        output_channels as usize,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
