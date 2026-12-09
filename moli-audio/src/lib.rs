//! Audio signal processing, PCM conversion, and media playback.

#[cfg(feature = "decode")]
pub mod decode;
pub mod dsp;
pub mod pcm;

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
pub mod playback;
