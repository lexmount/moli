use std::io::Cursor;

use moli_webapi::{
    audio_data::{AudioDataClonePayload, AudioDataInfo, AudioSampleFormat},
    encoded_chunk::ChunkClonePayload,
};
use symphonia::{
    core::{
        codecs::{
            CodecParameters,
            audio::{
                AudioCodecParameters, AudioDecoder, AudioDecoderOptions, well_known::CODEC_ID_AAC,
            },
        },
        formats::{FormatOptions, FormatReader},
        io::{MediaSourceStream, ReadBytes},
        packet::PacketRef,
        units::{Duration, Timestamp},
    },
    default::{codecs::AacDecoder, formats::AdtsReader},
};

pub(super) fn supports_codec(codec: &[u16]) -> bool {
    ["mp4a.40.2", "mp4a.40.02", "mp4a.67"]
        .iter()
        .any(|name| name.encode_utf16().eq(codec.iter().copied()))
}

pub(super) enum Decoder {
    Raw(Box<AacDecoder>),
    Adts(Option<Box<AacDecoder>>),
}

impl Decoder {
    pub(super) fn new(description: Option<Vec<u8>>) -> Option<Self> {
        let Some(description) = description else {
            return Some(Self::Adts(None));
        };
        let mut parameters = AudioCodecParameters::new();
        parameters
            .for_codec(CODEC_ID_AAC)
            .with_extra_data(description.into_boxed_slice());
        new_decoder(&parameters).ok().map(Self::Raw)
    }

    pub(super) fn decode(&mut self, chunk: ChunkClonePayload) -> Result<AudioDataClonePayload, ()> {
        let (decoder, packet) = match self {
            Self::Raw(decoder) => (decoder, None),
            Self::Adts(decoder) => {
                let (parameters, packet) = adts_packet(&chunk.bytes)?;
                if decoder.as_ref().is_none_or(|decoder| {
                    let previous = decoder.codec_params();
                    previous.sample_rate != parameters.sample_rate
                        || previous.channels != parameters.channels
                }) {
                    *decoder = Some(new_decoder(&parameters)?);
                }
                (
                    decoder.as_mut().expect("configured AAC decoder"),
                    Some(packet),
                )
            }
        };
        let packet = packet.as_ref().map_or_else(
            || PacketRef::new(0, Timestamp::ZERO, Duration::ZERO, &chunk.bytes),
            |packet| packet.as_packet_ref(),
        );
        let audio = decoder.decode_ref(&packet).map_err(|_| ())?;
        let mut bytes = Vec::new();
        audio.copy_bytes_to_vec_interleaved_as::<f32>(&mut bytes);
        Ok(AudioDataClonePayload {
            info: AudioDataInfo {
                format: AudioSampleFormat::F32,
                sample_rate: audio.spec().rate() as f32,
                number_of_frames: u32::try_from(audio.frames()).map_err(|_| ())?,
                number_of_channels: u32::try_from(audio.spec().channels().count())
                    .map_err(|_| ())?,
                timestamp: chunk.timestamp,
            },
            bytes,
        })
    }
}

fn new_decoder(parameters: &AudioCodecParameters) -> Result<Box<AacDecoder>, ()> {
    AacDecoder::try_new(parameters, &AudioDecoderOptions::default())
        .map(Box::new)
        .map_err(|_| ())
}

fn adts_packet(
    bytes: &[u8],
) -> Result<(AudioCodecParameters, symphonia::core::packet::Packet), ()> {
    let &[first, second, configuration, ..] = bytes else {
        return Err(());
    };
    // The demuxer can resynchronize across a stream. A WebCodecs chunk starts
    // at the sync word and contains exactly one AAC-LC frame.
    if first != 0xff || second & 0xf6 != 0xf0 || configuration >> 6 != 1 {
        return Err(());
    }
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut reader =
        Box::new(AdtsReader::try_new(stream, FormatOptions::default()).map_err(|_| ())?);
    let parameters = reader
        .tracks()
        .first()
        .and_then(|track| track.codec_params.as_ref())
        .and_then(CodecParameters::audio)
        .ok_or(())?
        .clone();
    let packet = reader.next_packet().map_err(|_| ())?.ok_or(())?;
    if reader.into_inner().pos() != bytes.len() as u64 {
        return Err(());
    }
    Ok((parameters, packet))
}
