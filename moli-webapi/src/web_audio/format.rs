//! Format limits shared by bounded offline contexts and AudioBuffer storage.

use super::*;

pub use dsp::format::{
    MAX_CHANNEL_COUNT, ScriptProcessorError, script_processor, script_processor_size,
};

pub fn validate(
    scope: &mut v8::PinScope<'_, '_>,
    channels: u32,
    length: u32,
    sample_rate: f32,
) -> bool {
    if !dsp::format::supported(channels, length, sample_rate) {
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
