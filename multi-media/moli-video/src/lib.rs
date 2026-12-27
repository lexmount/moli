#![cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]

mod fragmented;
mod fragmented_audio;
mod h264;
mod mp4;
mod worker;

pub use fragmented::FragmentAppend;
pub use h264::VideoFrame;
pub use moli_audio::playback::{AudioPlayback, PlaybackClock};
pub use mp4::{Mp4Decoder, VideoInput, VideoMetadata};
pub use worker::{DecodeRequest, DecodeResult, VideoWorker};
