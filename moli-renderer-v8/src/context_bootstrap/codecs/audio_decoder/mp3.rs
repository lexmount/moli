use moli_webapi::{audio_data::AudioDataClonePayload, encoded_chunk::ChunkClonePayload};
use symphonia::{
    core::{
        codecs::{
            CodecParameters,
            audio::{
                AudioCodecParameters, AudioDecoder, AudioDecoderOptions, well_known::CODEC_ID_MP3,
            },
        },
        formats::{FormatOptions, FormatReader},
        io::{MediaSourceStream, ReadBytes, ReadOnlySource},
        packet::PacketRef,
        units::{Duration, Timestamp},
    },
    default::{codecs::MpaDecoder, formats::MpaReader},
};

pub(super) fn supports_codec(codec: &[u16]) -> bool {
    ["mp3", "mp4a.69", "mp4a.6B"]
        .iter()
        .any(|name| name.encode_utf16().eq(codec.iter().copied()))
}

#[derive(Default)]
pub(super) struct Decoder {
    decoder: Option<Box<MpaDecoder>>,
    priming_frames: Option<usize>,
}

impl Decoder {
    pub(super) fn decode(
        &mut self,
        chunk: ChunkClonePayload,
    ) -> Result<Option<AudioDataClonePayload>, ()> {
        let (parameters, metadata_delay) = frame_info(&chunk.bytes)?;
        // Only the initial chunk can set the number of priming frames to discard.
        let priming_frames = self
            .priming_frames
            .get_or_insert(metadata_delay.unwrap_or(0) as usize);
        if metadata_delay.is_some() {
            return Ok(None);
        }

        if self.decoder.as_ref().is_none_or(|decoder| {
            let previous = decoder.codec_params();
            previous.sample_rate != parameters.sample_rate
                || previous.channels != parameters.channels
        }) {
            let decoder = MpaDecoder::try_new(&parameters, &AudioDecoderOptions::default())
                .map_err(|_| ())?;
            self.decoder = Some(Box::new(decoder));
        }
        let decoder = self.decoder.as_mut().expect("configured MP3 decoder");
        let packet = PacketRef::new(0, Timestamp::ZERO, Duration::ZERO, &chunk.bytes);
        let audio = decoder.decode_ref(&packet).map_err(|_| ())?;
        let discarded_frames = audio.frames().min(*priming_frames);
        *priming_frames -= discarded_frames;
        if discarded_frames == audio.frames() {
            return Ok(None);
        }
        let rate = i64::from(audio.spec().rate());
        let discarded_us = (discarded_frames as i64 * 1_000_000 + rate / 2) / rate;
        let timestamp = chunk.timestamp.saturating_add(discarded_us);
        super::decoded_audio(&audio, timestamp, discarded_frames).map(Some)
    }
}

fn frame_info(bytes: &[u8]) -> Result<(AudioCodecParameters, Option<u32>), ()> {
    // WebCodecs chunks start at the MPEG sync word and contain one MP3 frame.
    if !matches!(bytes, [0xff, flags, _, _, ..] if flags & 0xe0 == 0xe0) {
        return Err(());
    }
    let stream = MediaSourceStream::new(Box::new(ReadOnlySource::new(bytes)), Default::default());
    let reader = Box::new(MpaReader::try_new(stream, FormatOptions::default()).map_err(|_| ())?);
    let track = reader.tracks().first().ok_or(())?;
    let parameters = track
        .codec_params
        .as_ref()
        .and_then(CodecParameters::audio)
        .filter(|parameters| parameters.codec == CODEC_ID_MP3)
        .ok_or(())?
        .clone();
    let delay = track.delay.unwrap_or(0);
    // The reader consumes a metadata frame and rewinds for a playable frame.
    // MpaDecoder checks the exact input length when decoding a playable frame.
    let position = reader.into_inner().pos();
    if position == 0 {
        Ok((parameters, None))
    } else if position == bytes.len() as u64 {
        Ok((parameters, Some(delay)))
    } else {
        Err(())
    }
}
