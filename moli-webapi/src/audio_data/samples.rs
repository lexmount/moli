use moli_audio::pcm::{Format, SampleType};
use moli_webidl as webidl;

#[derive(Clone, Copy, Debug, Eq, PartialEq, webidl::WebIdlEnum)]
#[webidl(name = "AudioSampleFormat")]
#[repr(u32)]
pub enum AudioSampleFormat {
    #[webidl(token = "u8")]
    U8,
    #[webidl(token = "s16")]
    S16,
    #[webidl(token = "s32")]
    S32,
    #[webidl(token = "f32")]
    F32,
    #[webidl(token = "u8-planar")]
    U8Planar,
    #[webidl(token = "s16-planar")]
    S16Planar,
    #[webidl(token = "s32-planar")]
    S32Planar,
    #[webidl(token = "f32-planar")]
    F32Planar,
}

impl AudioSampleFormat {
    pub fn from_wire_code(code: u32) -> Option<Self> {
        const FORMATS: [AudioSampleFormat; 8] = [
            AudioSampleFormat::U8,
            AudioSampleFormat::S16,
            AudioSampleFormat::S32,
            AudioSampleFormat::F32,
            AudioSampleFormat::U8Planar,
            AudioSampleFormat::S16Planar,
            AudioSampleFormat::S32Planar,
            AudioSampleFormat::F32Planar,
        ];
        FORMATS.get(code as usize).copied()
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::U8 => "u8",
            Self::S16 => "s16",
            Self::S32 => "s32",
            Self::F32 => "f32",
            Self::U8Planar => "u8-planar",
            Self::S16Planar => "s16-planar",
            Self::S32Planar => "s32-planar",
            Self::F32Planar => "f32-planar",
        }
    }

    pub(super) fn pcm_format(self) -> Format {
        let (sample_type, planar) = match self {
            Self::U8 => (SampleType::U8, false),
            Self::S16 => (SampleType::S16, false),
            Self::S32 => (SampleType::S32, false),
            Self::F32 => (SampleType::F32, false),
            Self::U8Planar => (SampleType::U8, true),
            Self::S16Planar => (SampleType::S16, true),
            Self::S32Planar => (SampleType::S32, true),
            Self::F32Planar => (SampleType::F32, true),
        };
        Format {
            sample_type,
            planar,
        }
    }
}
