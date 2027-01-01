//! MP4 fragment demuxing for AAC tracks.

use anyhow::{Result, anyhow, ensure};
use bytes::{Bytes, BytesMut};
use moli_audio::playback::AacTrack;
use rsmpeg::ffi;

use crate::AudioPlayback;
use crate::fragmented::{MAX_TRACK_BYTES, add_range, next_mp4_box};
use crate::mp4::{as_seconds, open_mp4, read_track_packet};

pub(super) struct FragmentedAudio {
    playback: AudioPlayback,
    pending: BytesMut,
    init: Option<Bytes>,
    moof: Option<Bytes>,
    track: Option<AacTrack>,
    ranges: Vec<(f64, f64)>,
}

impl FragmentedAudio {
    pub(super) fn new(playback: AudioPlayback) -> Self {
        Self {
            playback,
            pending: BytesMut::new(),
            init: None,
            moof: None,
            track: None,
            ranges: Vec::new(),
        }
    }

    pub(super) fn append(&mut self, bytes: Bytes, offset: f64) -> Result<Vec<(f64, f64)>> {
        ensure!(
            offset.is_finite() && offset.abs() <= 1e8,
            "invalid MP4 timestamp offset"
        );
        ensure!(
            self.pending.len()
                + self.init.as_ref().map_or(0, Bytes::len)
                + self.moof.as_ref().map_or(0, Bytes::len)
                + bytes.len()
                <= MAX_TRACK_BYTES,
            "fragmented AAC input is full"
        );
        self.pending.extend_from_slice(&bytes);
        while let Some((kind, data)) = next_mp4_box(&mut self.pending)? {
            match &kind {
                b"moov" => self.set_init(data)?,
                b"moof" => {
                    ensure!(
                        self.init.is_some(),
                        "AAC fragment has no initialization segment"
                    );
                    ensure!(self.moof.is_none(), "AAC fragment has no media data");
                    self.moof = Some(data);
                }
                b"mdat" => {
                    let moof = self
                        .moof
                        .take()
                        .ok_or_else(|| anyhow!("AAC media data has no fragment header"))?;
                    self.decode_fragment(moof, data, offset)?;
                }
                _ => {}
            }
        }
        Ok(self.ranges.clone())
    }

    fn set_init(&mut self, init: Bytes) -> Result<()> {
        if let Some(previous) = &self.init {
            ensure!(
                previous == &init,
                "changing AAC track configuration is unsupported"
            );
            return Ok(());
        }
        let format = open_mp4(vec![init.clone()])?;
        let (stream, _) = aac_stream(&format)?;
        let parameters = format.streams()[stream].codecpar();
        ensure!(
            !parameters.extradata.is_null() && (2..=4096).contains(&parameters.extradata_size),
            "missing AAC AudioSpecificConfig"
        );
        // FFmpeg owns the codec configuration for as long as the format is alive.
        let extra_data = unsafe {
            std::slice::from_raw_parts(parameters.extradata, parameters.extradata_size as usize)
        };
        self.track = Some(AacTrack::new(self.playback.clone(), extra_data)?);
        self.init = Some(init);
        Ok(())
    }

    fn decode_fragment(&mut self, moof: Bytes, data: Bytes, offset: f64) -> Result<()> {
        let init = self
            .init
            .as_ref()
            .ok_or_else(|| anyhow!("missing AAC initialization"))?;
        let mut format = open_mp4(vec![init.clone(), moof, data])?;
        let (stream, time_base) = aac_stream(&format)?;
        let mut fragment = self
            .track
            .as_mut()
            .ok_or_else(|| anyhow!("missing AAC decoder"))?
            .begin_fragment();
        while let Some(packet) = read_track_packet(&mut format, stream, time_base)? {
            ensure!(
                packet.pts != ffi::AV_NOPTS_VALUE,
                "AAC packet has no presentation time"
            );
            if packet.size <= 0 || packet.data.is_null() {
                continue;
            }
            // The demuxed buffer stays alive until decode_packet returns.
            let bytes = unsafe { std::slice::from_raw_parts(packet.data, packet.size as usize) };
            fragment.decode_packet(as_seconds(packet.pts) + offset, bytes)?;
        }
        if let Some(decoded) = fragment.finish()? {
            let sample_period = 1.0 / f64::from(decoded.sample_rate);
            for (start, end) in decoded.ranges {
                add_range(&mut self.ranges, start, end, sample_period);
            }
        }
        Ok(())
    }
}

fn aac_stream(format: &rsmpeg::avformat::AVFormatContextInput) -> Result<(usize, ffi::AVRational)> {
    let (index, stream) = format
        .streams()
        .iter()
        .enumerate()
        .find(|(_, stream)| {
            let parameters = stream.codecpar();
            parameters.codec_type == ffi::AVMEDIA_TYPE_AUDIO
                && parameters.codec_id == ffi::AV_CODEC_ID_AAC
        })
        .ok_or_else(|| anyhow!("no AAC audio track in MP4"))?;
    ensure!(
        stream.time_base.num > 0 && stream.time_base.den > 0,
        "invalid AAC time base"
    );
    Ok((index, stream.time_base))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmented_aac_reaches_the_output_without_a_web_audio_context() {
        use crate::PlaybackClock;
        use moli_audio::output::{Output, OutputMode, install_output};
        use std::time::Instant;

        static OUTPUT: parking_lot::Mutex<Option<Output>> = parking_lot::Mutex::new(None);
        struct Device;
        impl Drop for Device {
            fn drop(&mut self) {
                OUTPUT.lock().take();
            }
        }
        install_output(OutputMode::MediaOnly, |output| {
            assert!(OUTPUT.lock().replace(output).is_none());
            Some(Box::new(Device))
        });

        let playback = AudioPlayback::default();
        let clock = PlaybackClock {
            anchor: Instant::now(),
            position: 1.0,
            rate: 1.0,
            limit: 2.0,
        };
        playback.set_gain(0.5);
        playback.set_clock(Some(clock));
        assert!(OUTPUT.lock().is_none());

        let mut track = FragmentedAudio::new(playback.clone());
        let fixture = include_bytes!("../tests/fixtures/aac-fragmented.mp4");
        track.append(Bytes::from_static(fixture), 0.5).unwrap();
        let mut expected = [[0.0; 2]; 128];
        playback.copy_frames(clock.position, 1.0 / 48_000.0, &mut expected);
        let mut samples = [0.0; 256];
        OUTPUT
            .lock()
            .as_mut()
            .unwrap()
            .render(&mut samples, 48_000, clock.anchor);
        assert!(samples.iter().any(|s| s.abs() > 0.01));
        assert_eq!(samples, expected.as_flattened());

        playback.set_clock(None);
        assert!(OUTPUT.lock().is_none());
        playback.set_clock(Some(clock));
        assert!(OUTPUT.lock().is_some());
        playback.set_gain(0.0);
        assert!(OUTPUT.lock().is_none());
    }

    #[test]
    fn fragmented_aac_decodes_stereo_at_the_media_timestamp() {
        let fixture = include_bytes!("../tests/fixtures/aac-fragmented.mp4");
        let playback = AudioPlayback::default();
        playback.set_gain(1.0);
        let mut track = FragmentedAudio::new(playback.clone());
        let mut ranges = Vec::new();
        for bytes in fixture.chunks(97) {
            ranges = track.append(Bytes::copy_from_slice(bytes), 0.5).unwrap();
        }
        assert_eq!(ranges.len(), 1);
        assert!((ranges[0].0 - 0.5).abs() < 0.001);
        assert!(ranges[0].1 > 2.5);
        assert_eq!(playback.format(), Some((44100, 2)));
        let mut values = [[0.0; 2]; 40];
        playback.copy_frames(0.25, 0.0, &mut values[..1]);
        assert_eq!(values[0], [0.0; 2]);
        playback.copy_frames(1.0, 1.0 / 44100.0, &mut values);
        assert!(
            values
                .iter()
                .any(|[left, right]| left.abs() > 0.03 && right.abs() > 0.03)
        );
        assert!(
            values
                .iter()
                .any(|[left, right]| (left - right).abs() > 0.03)
        );
        playback.set_gain(0.0);
        playback.copy_frames(1.0, 1.0 / 44100.0, &mut values);
        assert_eq!(values, [[0.0; 2]; 40]);
    }
}
