//! AAC decoding and timestamped PCM playback for media tracks.

use std::{collections::BTreeMap, sync::Arc, time::Instant};

use anyhow::{Result, ensure};
use parking_lot::Mutex;
use symphonia::{
    core::{
        codecs::audio::{
            AudioCodecParameters, AudioDecoder, AudioDecoderOptions, well_known::CODEC_ID_AAC,
        },
        packet::PacketRef,
        units::{Duration, Timestamp},
    },
    default::codecs::AacDecoder,
};

#[cfg(feature = "audio-ext")]
use crate::output;

const MAX_PCM_SAMPLES: usize = 128 * 1024 * 1024 / size_of::<i16>();

/// One media timeline and its acknowledged playable end, shared with the audio callback.
#[derive(Clone, Copy)]
pub struct PlaybackClock {
    pub anchor: Instant,
    pub position: f64,
    pub rate: f64,
    pub limit: f64,
}

impl PlaybackClock {
    pub fn position_at(self, now: Instant) -> f64 {
        (self.position + now.duration_since(self.anchor).as_secs_f64() * self.rate).min(self.limit)
    }
}

/// Shares the media element's clock and gain with the audio output callback.
#[derive(Clone, Default)]
pub struct AudioPlayback {
    state: Arc<Mutex<AudioState>>,
    // All clones share one registration. The device only references the PCM
    // state, so it cannot keep the registration or media element alive.
    #[cfg(feature = "audio-ext")]
    stream: Arc<Mutex<Option<output::Stream>>>,
}

#[derive(Default)]
struct AudioState {
    rate: u32,
    channels: usize,
    blocks: BTreeMap<i64, Vec<i16>>,
    sample_count: usize,
    clock: Option<PlaybackClock>,
    gain: f32,
}

impl AudioPlayback {
    pub fn set_clock(&self, clock: Option<PlaybackClock>) {
        self.state.lock().clock = clock;
        self.update_output();
    }

    pub fn set_gain(&self, gain: f32) {
        self.state.lock().gain = gain;
        self.update_output();
    }

    fn update_output(&self) {
        #[cfg(feature = "audio-ext")]
        {
            // PCM delivery and media controls may race on different threads.
            // Check the latest state under the registration lock in both cases.
            let mut stream = self.stream.lock();
            let state = self.state.lock();
            let playing = state.rate != 0 && state.clock.is_some() && state.gain != 0.0;
            drop(state);
            if !playing {
                *stream = None;
            } else if stream.is_none() {
                *stream = output::Stream::connect(self.state.clone());
            }
        }
    }

    pub fn format(&self) -> Option<(u32, usize)> {
        let state = self.state.lock();
        (state.rate > 0).then_some((state.rate, state.channels))
    }

    /// Fill a buffer with stereo PCM at the requested media time and frame interval.
    pub fn copy_frames(&self, start: f64, step: f64, output: &mut [[f32; 2]]) {
        let state = self.state.lock();
        for (frame, sample) in output
            .iter_mut()
            .zip(state.frames(start, step, f64::INFINITY))
        {
            *frame = sample;
        }
    }
}

/// Decodes timestamped AAC packets for one media track.
pub struct AacTrack {
    playback: AudioPlayback,
    decoder: AacDecoder,
    next_timestamp: Option<f64>,
}

impl AacTrack {
    pub fn new(playback: AudioPlayback, audio_specific_config: &[u8]) -> Result<Self> {
        let mut codec = AudioCodecParameters::new();
        codec
            .for_codec(CODEC_ID_AAC)
            .with_extra_data(audio_specific_config.into());
        Ok(Self {
            playback,
            decoder: AacDecoder::try_new(&codec, &AudioDecoderOptions::default())?,
            next_timestamp: None,
        })
    }

    pub fn begin_fragment(&mut self) -> AacFragment<'_> {
        AacFragment {
            track: self,
            format: None,
            sample_count: 0,
            blocks: Vec::new(),
        }
    }
}

/// Accumulates PCM until the demuxer has processed an entire fragment.
pub struct AacFragment<'a> {
    track: &'a mut AacTrack,
    format: Option<(u32, usize)>,
    sample_count: usize,
    blocks: Vec<(i64, Vec<i16>)>,
}

pub struct BufferedFragment {
    pub sample_rate: u32,
    pub ranges: Vec<(f64, f64)>,
}

impl AacFragment<'_> {
    pub fn decode_packet(&mut self, time: f64, bytes: &[u8]) -> Result<()> {
        if self
            .track
            .next_timestamp
            .is_some_and(|next| (next - time).abs() > 0.002)
        {
            self.track.decoder.reset();
        }
        let audio = self.track.decoder.decode_ref(&PacketRef::new(
            0,
            Timestamp::ZERO,
            Duration::ZERO,
            bytes,
        ))?;
        let rate = audio.spec().rate();
        let channels = audio.spec().channels().count();
        ensure!(
            rate > 0 && (1..=2).contains(&channels),
            "unsupported AAC channel layout"
        );
        ensure!(
            self.format.is_none_or(|format| format == (rate, channels)),
            "AAC format changed inside a fragment"
        );
        self.format = Some((rate, channels));
        self.sample_count += audio.frames() * channels;
        ensure!(
            self.sample_count <= MAX_PCM_SAMPLES,
            "AAC fragment exceeds the decoded audio limit"
        );
        let mut samples = Vec::<i16>::new();
        audio.copy_to_vec_interleaved(&mut samples);
        self.track.next_timestamp = Some(time + audio.frames() as f64 / f64::from(rate));
        let start = (time * f64::from(rate)).round() as i64;
        self.blocks.push((start, samples));
        Ok(())
    }

    /// Publishes the fragment's PCM and returns its decoded media ranges.
    pub fn finish(self) -> Result<Option<BufferedFragment>> {
        let Some((rate, channels)) = self.format else {
            return Ok(None);
        };
        let mut state = self.track.playback.state.lock();
        ensure!(
            state.rate == 0 || (state.rate, state.channels) == (rate, channels),
            "changing AAC PCM format is unsupported"
        );
        ensure!(
            state.sample_count + self.sample_count <= MAX_PCM_SAMPLES,
            "AAC track buffer is full"
        );
        let first_fragment = state.rate == 0;
        state.rate = rate;
        state.channels = channels;
        let mut ranges = Vec::with_capacity(self.blocks.len());
        for (start, block) in self.blocks {
            let end = (start + (block.len() / channels) as i64) as f64 / f64::from(rate);
            ranges.push(((start as f64 / f64::from(rate)).max(0.0), end));
            state.sample_count += block.len();
            if let Some(previous) = state.blocks.insert(start, block) {
                state.sample_count -= previous.len();
            }
        }
        drop(state);
        if first_fragment {
            self.track.playback.update_output();
        }
        Ok(Some(BufferedFragment {
            sample_rate: rate,
            ranges,
        }))
    }
}

impl AudioState {
    fn frames(&self, start: f64, step: f64, limit: f64) -> impl Iterator<Item = [f32; 2]> + '_ {
        use std::ops::Bound::{Excluded, Unbounded};

        let start = start * f64::from(self.rate);
        let step = step * f64::from(self.rate);
        let limit = limit * f64::from(self.rate);
        let first = start.floor() as i64;
        let mut current = self.blocks.range(..=first).next_back();
        let mut following = self.blocks.range((Excluded(first), Unbounded)).peekable();
        let gain = self.gain / 32768.0;
        (0_usize..).map(move |index| {
            let position = start + index as f64 * step;
            if position >= limit {
                return [0.0; 2];
            }
            let floor = position.floor();
            let index = floor as i64;
            // Both output channels share this walk over blocks, including
            // when resampling skips across a gap or an overlapping block.
            while following.peek().is_some_and(|(start, _)| **start <= index) {
                current = following.next();
            }
            let Some((&start, block)) = current else {
                return [0.0; 2];
            };
            let frames = block.len() / self.channels;
            let offset = index.saturating_sub(start) as usize;
            if offset >= frames {
                return [0.0; 2];
            }
            let next = (offset + 1).min(frames - 1);
            let fraction = position - floor;
            let sample = |channel| {
                let a = f32::from(block[offset * self.channels + channel]);
                let b = f32::from(block[next * self.channels + channel]);
                crate::pcm::interpolate(a, b, fraction) * gain
            };
            [sample(0), sample(self.channels - 1)]
        })
    }
}

#[cfg(feature = "audio-ext")]
impl output::Source for Mutex<AudioState> {
    fn mix(&self, frames: &mut [[f32; 2]], rate: u32, start: Instant) {
        let Some(state) = self.try_lock() else {
            return;
        };
        let Some(clock) = state.clock else {
            return;
        };
        // Seek, play or rate changes can put the new anchor partway through
        // this device span. Leave the earlier samples to the other sources.
        let rate = f64::from(rate);
        let elapsed = callback_start(clock.anchor, start);
        let skip = (-elapsed * rate).ceil() as usize;
        if skip >= frames.len() {
            return;
        }
        let time = clock.position + (elapsed + skip as f64 / rate) * clock.rate;
        let samples = state.frames(time, clock.rate / rate, clock.limit);
        for (frame, sample) in frames[skip..].iter_mut().zip(samples) {
            output::add(frame, sample);
        }
    }
}

#[cfg(any(test, feature = "audio-ext"))]
fn callback_start(anchor: Instant, start: Instant) -> f64 {
    start.checked_duration_since(anchor).map_or_else(
        || -(anchor - start).as_secs_f64(),
        |elapsed| elapsed.as_secs_f64(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stereo_resampling_crosses_pcm_blocks_and_leaves_gaps_silent() {
        let state = AudioState {
            rate: 4,
            channels: 2,
            blocks: BTreeMap::from([(0, vec![0, 8192, 16384, -8192]), (3, vec![-16384, 16384])]),
            gain: 1.0,
            ..AudioState::default()
        };
        assert_eq!(
            state
                .frames(0.125, 0.125, f64::INFINITY)
                .take(7)
                .collect::<Vec<_>>(),
            [
                [0.25, 0.0],
                [0.5, -0.25],
                [0.5, -0.25],
                [0.0, 0.0],
                [0.0, 0.0],
                [-0.5, 0.5],
                [-0.5, 0.5],
            ]
        );
    }

    #[test]
    fn pcm_stops_at_the_acknowledged_end_until_the_clock_resumes() {
        let playback = AudioPlayback::default();
        let anchor = Instant::now();
        playback.set_clock(Some(PlaybackClock {
            anchor,
            position: 0.0,
            rate: 1.0,
            limit: 1.0,
        }));
        {
            let mut state = playback.state.lock();
            state.rate = 4;
            state.channels = 1;
            state.gain = 1.0;
            // The decoder can insert PCM before the Page consumes the append result.
            state.blocks.insert(0, vec![16384; 8]);
            let clock = state.clock.unwrap();
            assert_eq!(
                state
                    .frames(0.75, 0.25, clock.limit)
                    .take(3)
                    .collect::<Vec<_>>(),
                [[0.5; 2], [0.0; 2], [0.0; 2]]
            );
        }

        let anchor = anchor + std::time::Duration::from_secs(8);
        playback.set_clock(Some(PlaybackClock {
            anchor,
            position: 1.0,
            rate: 1.0,
            limit: 2.0,
        }));
        let state = playback.state.lock();
        let clock = state.clock.unwrap();
        let now = anchor + std::time::Duration::from_millis(250);
        assert_eq!(clock.position_at(now), 1.25);
        assert_eq!(
            state
                .frames(clock.position_at(now), 0.25, clock.limit)
                .next(),
            Some([0.5; 2])
        );
    }

    #[test]
    fn audio_positions_follow_the_device_timestamp_for_late_callbacks() {
        let anchor = Instant::now();
        let now = anchor + std::time::Duration::from_millis(100);
        assert!(
            (callback_start(anchor, now - std::time::Duration::from_millis(30)) - 0.070).abs()
                < 1e-9
        );
        assert!(
            (callback_start(anchor, now + std::time::Duration::from_millis(30)) - 0.130).abs()
                < 1e-9
        );
        assert!(
            (callback_start(now, anchor + std::time::Duration::from_millis(30)) + 0.070).abs()
                < 1e-9
        );
    }
}
