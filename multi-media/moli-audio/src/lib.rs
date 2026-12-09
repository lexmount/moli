//! Audio signal processing, PCM conversion, and media playback.

#[cfg(feature = "audio-ext")]
pub mod decode;
#[cfg(feature = "decode")]
pub mod decode_file;
pub mod dsp;
#[cfg(any(
    feature = "audio-ext",
    all(
        feature = "media-ext",
        any(target_os = "linux", target_os = "macos"),
        target_pointer_width = "64"
    )
))]
pub mod output;
pub mod pcm;

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
pub mod playback;
