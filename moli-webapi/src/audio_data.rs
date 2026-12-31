//! Immutable PCM resources exposed through WebCodecs AudioData.

mod pcm;
pub use pcm::{PcmDecodeError, PcmDecoder};
mod samples;

use crate::interfaces as web_api_interfaces;
use moli_audio::pcm::{CopyPlan, Layout};
use moli_v8_util::{
    array_buffer_from_bytes, get_private_value, set_private_value, throw_range_error,
    throw_type_error, v8str,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiInstance, WebApiObject};
use moli_webidl as webidl;

pub use samples::AudioSampleFormat;

const FORMAT: &str = "__moliAudioDataFormat";
const SAMPLE_RATE: &str = "__moliAudioDataSampleRate";
const FRAMES: &str = "__moliAudioDataFrames";
const CHANNELS: &str = "__moliAudioDataChannels";
const TIMESTAMP: &str = "__moliAudioDataTimestamp";
const DURATION: &str = "__moliAudioDataDuration";
const DATA: &str = "__moliAudioDataResource";

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "AudioDataInit")]
struct AudioDataInit<'s> {
    #[webidl(required, converter = "raw")]
    data: webidl::AllowSharedBufferSource<'s>,
    #[webidl(required, converter = "enum")]
    format: AudioSampleFormat,
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    number_of_channels: u32,
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    number_of_frames: u32,
    #[webidl(required, converter = "float")]
    sample_rate: f32,
    #[webidl(required, converter = "enforce_range_long_long")]
    timestamp: i64,
    #[webidl(converter = "raw", default = webidl::Sequence(Vec::new()))]
    transfer: webidl::Sequence<v8::Local<'s, v8::ArrayBuffer>>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioData")]
struct ConstructorArgs<'s> {
    #[webidl(required, dictionary)]
    init: AudioDataInit<'s>,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "AudioDataCopyToOptions")]
struct CopyOptions {
    #[webidl(converter = "enum")]
    format: Option<AudioSampleFormat>,
    #[webidl(converter = "enforce_range_unsigned_long")]
    frame_count: Option<u32>,
    #[webidl(converter = "enforce_range_unsigned_long", default = 0)]
    frame_offset: u32,
    #[webidl(required, converter = "enforce_range_unsigned_long")]
    plane_index: u32,
}

impl CopyOptions {
    fn plan(self, info: AudioDataInfo) -> Option<CopyPlan> {
        let source = info.pcm_layout();
        let format = self
            .format
            .map_or(source.format, AudioSampleFormat::pcm_format);
        CopyPlan::new(
            source,
            format,
            self.plane_index as usize,
            self.frame_offset as usize,
            self.frame_count.map(|count| count as usize),
        )
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioData.allocationSize")]
struct AllocationArgs {
    #[webidl(required, dictionary)]
    options: CopyOptions,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioData.copyTo")]
struct CopyArgs<'s> {
    #[webidl(required, converter = "raw")]
    destination: webidl::AllowSharedBufferSource<'s>,
    #[webidl(required, dictionary)]
    options: CopyOptions,
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::AudioData, require_prototype)]
struct AudioDataObject<'s> {
    #[webapi(slot = FORMAT)]
    format: &'static str,
    #[webapi(slot = SAMPLE_RATE)]
    sample_rate: f64,
    #[webapi(slot = FRAMES)]
    frames: u32,
    #[webapi(slot = CHANNELS)]
    channels: u32,
    #[webapi(slot = TIMESTAMP)]
    timestamp: f64,
    #[webapi(slot = DURATION)]
    duration: f64,
    #[webapi(slot = DATA)]
    data: v8::Local<'s, v8::ArrayBuffer>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AudioData, enumerable, signature)]
struct AudioDataPrototype {
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, FORMAT))]
    format: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, SAMPLE_RATE))]
    sample_rate: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, FRAMES))]
    number_of_frames: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, CHANNELS))]
    number_of_channels: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, TIMESTAMP))]
    timestamp: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, DURATION))]
    duration: (),
    #[webapi(method, length = 1, resolved_callback = allocation_size)]
    allocation_size: (),
    #[webapi(method, length = 2, resolved_callback = copy_to)]
    copy_to: (),
    #[webapi(method, length = 0, resolved_callback = clone_audio)]
    clone: (),
    #[webapi(method, length = 0, resolved_callback = close)]
    close: (),
}

#[derive(Clone, Copy, Debug)]
pub struct AudioDataInfo {
    pub format: AudioSampleFormat,
    pub sample_rate: f32,
    pub number_of_frames: u32,
    pub number_of_channels: u32,
    pub timestamp: i64,
}

impl AudioDataInfo {
    fn pcm_layout(self) -> Layout {
        Layout {
            format: self.format.pcm_format(),
            channels: self.number_of_channels as usize,
            frames: self.number_of_frames as usize,
        }
    }

    fn required_size(self) -> Option<usize> {
        if !self.sample_rate.is_finite() || self.sample_rate <= 0.0 {
            return None;
        }
        self.pcm_layout().byte_len()
    }

    fn declaration(self, data: v8::Local<'_, v8::ArrayBuffer>) -> AudioDataObject<'_> {
        let duration = f64::from(self.number_of_frames) / f64::from(self.sample_rate) * 1_000_000.0;
        AudioDataObject::new(
            self.format.label(),
            f64::from(self.sample_rate),
            self.number_of_frames,
            self.number_of_channels,
            self.timestamp as f64,
            (duration as u64) as f64,
            data,
        )
    }
}

pub struct AudioDataClonePayload {
    pub info: AudioDataInfo,
    pub bytes: Vec<u8>,
}

pub fn install_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    AudioDataPrototype::initialize_prototype_template(scope, template.prototype_template(scope));
}

pub fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "AudioData requires the 'new' operator.");
        return;
    }
    let Some(ConstructorArgs { init }) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    let info = AudioDataInfo {
        format: init.format,
        sample_rate: init.sample_rate,
        number_of_frames: init.number_of_frames,
        number_of_channels: init.number_of_channels,
        timestamp: init.timestamp,
    };
    let Some(size) = info
        .required_size()
        .filter(|&size| size <= init.data.byte_length())
    else {
        throw_type_error(
            scope,
            "Invalid AudioData dimensions or insufficient sample data.",
        );
        return;
    };
    for (index, buffer) in init.transfer.0.iter().enumerate() {
        if buffer.was_detached()
            || !buffer.is_detachable()
            || init.transfer.0[..index]
                .iter()
                .any(|earlier| buffer.strict_equals((*earlier).into()))
        {
            webidl::throw_dom_exception(
                scope,
                "DataCloneError",
                "The transfer list contains an invalid ArrayBuffer.",
            );
            return;
        }
    }
    // Read the source only after all observable dictionary conversions.
    let bytes = init
        .data
        .copy_prefix(scope, size)
        .expect("AudioData source length already validated");
    let Some(data) = array_buffer_from_bytes(scope, bytes) else {
        return;
    };
    info.declaration(data)
        .initialize(scope, args.this())
        .expect("AudioData native slots");
    for buffer in init.transfer.0 {
        if buffer.detach(None) != Some(true) {
            webidl::throw_dom_exception(
                scope,
                "DataCloneError",
                "The ArrayBuffer could not be transferred.",
            );
            return;
        }
    }
    rv.set(args.this().into());
}

fn slot_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let slot = args.data().to_rust_string_lossy(scope);
    let target = instance.target();
    rv.set(get_private_value(scope, target, &slot).expect("AudioData slot"));
}

fn resource<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::ArrayBuffer>)> {
    let target = instance.target();
    let data = v8::Local::try_from(get_private_value(scope, target, DATA)?).ok()?;
    Some((target, data))
}

pub fn is_closed<'s>(scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) -> bool {
    web_api_interfaces::AudioData::DESCRIPTOR
        .resolve_instance(scope, object)
        .and_then(|instance| resource(scope, instance))
        .is_none()
}

fn read_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
) -> AudioDataInfo {
    let number = |scope: &mut v8::PinScope<'s, '_>, key| {
        get_private_value(scope, target, key)
            .and_then(|value| value.number_value(scope))
            .expect("AudioData numeric slot")
    };
    let format = get_private_value(scope, target, FORMAT).expect("AudioData sample format");
    AudioDataInfo {
        format: <AudioSampleFormat as webidl::WebIdlEnum>::parse_token(
            &format.to_rust_string_lossy(scope),
        )
        .expect("native sample format"),
        sample_rate: number(scope, SAMPLE_RATE) as f32,
        number_of_frames: number(scope, FRAMES) as u32,
        number_of_channels: number(scope, CHANNELS) as u32,
        timestamp: number(scope, TIMESTAMP) as i64,
    }
}

fn require_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
) -> Option<(AudioDataInfo, v8::Local<'s, v8::ArrayBuffer>)> {
    let Some((target, data)) = resource(scope, instance) else {
        webidl::throw_dom_exception(scope, "InvalidStateError", "The AudioData is closed.");
        return None;
    };
    Some((read_info(scope, target), data))
}

fn allocation_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(AllocationArgs { options }) = webidl::parse_args::<AllocationArgs>(scope, &args)
    else {
        return;
    };
    let Some((info, _)) = require_open(scope, instance) else {
        return;
    };
    let Some(size) = options
        .plan(info)
        .and_then(|plan| u32::try_from(plan.byte_len()).ok())
    else {
        throw_range_error(scope, "Invalid AudioData copy range.");
        return;
    };
    rv.set_uint32(size);
}

fn copy_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(CopyArgs {
        destination,
        options,
    }) = webidl::parse_args::<CopyArgs>(scope, &args)
    else {
        return;
    };
    let Some((info, data)) = require_open(scope, instance) else {
        return;
    };
    let Some(plan) = options.plan(info) else {
        throw_range_error(scope, "Invalid AudioData copy range.");
        return;
    };
    if plan.byte_len() > destination.byte_length() {
        throw_range_error(scope, "The destination buffer is too small.");
        return;
    }
    let backing = data.get_backing_store();
    let samples = plan
        .copy_samples(&backing)
        .expect("AudioData storage should match its PCM layout");
    assert!(destination.write_bytes(scope, &samples));
}

fn clone_audio<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some((info, data)) = require_open(scope, instance)
        && let Ok(clone) = info.declaration(data).bind(scope)
    {
        rv.set(clone.into());
    }
}

fn close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue<'_, v8::Value>,
) {
    close_audio(scope, instance);
}

pub fn close_object<'s>(scope: &mut v8::PinScope<'s, '_>, object: v8::Local<'s, v8::Object>) {
    if let Some(instance) =
        web_api_interfaces::AudioData::DESCRIPTOR.resolve_instance(scope, object)
    {
        close_audio(scope, instance);
    }
}

fn close_audio<'s>(scope: &mut v8::PinScope<'s, '_>, instance: WebApiInstance<'s>) {
    if let Some((target, _)) = resource(scope, instance) {
        let null = v8::null(scope);
        let zero = v8::Integer::new(scope, 0);
        set_private_value(scope, target, DATA, null.into());
        set_private_value(scope, target, FORMAT, null.into());
        for key in [SAMPLE_RATE, FRAMES, CHANNELS, DURATION] {
            set_private_value(scope, target, key, zero.into());
        }
    }
}

pub fn clone_payload_from_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<AudioDataClonePayload> {
    let instance = web_api_interfaces::AudioData::DESCRIPTOR.resolve_instance(scope, object)?;
    let (target, data) = resource(scope, instance)?;
    Some(AudioDataClonePayload {
        info: read_info(scope, target),
        bytes: data
            .get_backing_store()
            .iter()
            .map(|byte| byte.get())
            .collect(),
    })
}

pub fn build_from_clone_payload<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    payload: AudioDataClonePayload,
) -> Option<v8::Local<'s, v8::Object>> {
    if payload.info.required_size()? != payload.bytes.len() {
        return None;
    }
    let data = array_buffer_from_bytes(scope, payload.bytes)?;
    payload.info.declaration(data).bind(scope).ok()
}
