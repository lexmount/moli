use super::*;
use std::cell::Cell;

pub(super) const FFT_SIZE: &str = "__moliAnalyserFftSize";
const MIN_DECIBELS: &str = "__moliAnalyserMinDecibels";
const MAX_DECIBELS: &str = "__moliAnalyserMaxDecibels";
const SMOOTHING: &str = "__moliAnalyserSmoothing";
const WAVEFORM: &str = "__moliAnalyserWaveform";
const SPECTRUM: &str = "__moliAnalyserSpectrum";
const SAMPLE_BYTES: usize = size_of::<f32>();

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::AnalyserNode, require_prototype)]
struct ObjectDeclaration {
    #[webapi(slot = FFT_SIZE)]
    fft_size: f64,
    #[webapi(slot = MIN_DECIBELS)]
    min_decibels: f64,
    #[webapi(slot = MAX_DECIBELS)]
    max_decibels: f64,
    #[webapi(slot = SMOOTHING)]
    smoothing_time_constant: f64,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AnalyserNode, enumerable, signature)]
struct PrototypeDeclaration {
    #[webapi(accessor_property = "fftSize", resolved_getter = get_number, resolved_setter = set_fft_size, data = v8str(scope, FFT_SIZE))]
    fft_size: (),
    #[webapi(accessor_property = "frequencyBinCount", resolved_getter = get_bin_count)]
    frequency_bin_count: (),
    #[webapi(accessor_property = "minDecibels", resolved_getter = get_number, resolved_setter = set_number, data = v8str(scope, MIN_DECIBELS), setter_data = v8str(scope, MIN_DECIBELS))]
    min_decibels: (),
    #[webapi(accessor_property = "maxDecibels", resolved_getter = get_number, resolved_setter = set_number, data = v8str(scope, MAX_DECIBELS), setter_data = v8str(scope, MAX_DECIBELS))]
    max_decibels: (),
    #[webapi(accessor_property = "smoothingTimeConstant", resolved_getter = get_number, resolved_setter = set_number, data = v8str(scope, SMOOTHING), setter_data = v8str(scope, SMOOTHING))]
    smoothing_time_constant: (),
    #[webapi(method, length = 1, resolved_callback = get_float_frequency)]
    get_float_frequency_data: (),
    #[webapi(method, length = 1, resolved_callback = get_float_time)]
    get_float_time_domain_data: (),
    #[webapi(method, length = 1, resolved_callback = get_byte_frequency)]
    get_byte_frequency_data: (),
    #[webapi(method, length = 1, resolved_callback = get_byte_time)]
    get_byte_time_domain_data: (),
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "AnalyserOptions")]
struct Options {
    #[webidl(inherit)]
    node: node::AudioNodeOptions,
    fft_size: Option<u32>,
    #[webidl(converter = "double")]
    max_decibels: Option<f64>,
    #[webidl(converter = "double")]
    min_decibels: Option<f64>,
    #[webidl(converter = "double")]
    smoothing_time_constant: Option<f64>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AnalyserNode")]
struct ConstructorArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::BaseAudioContext)]
    context: v8::Local<'s, v8::Object>,
    #[webidl(dictionary)]
    options: Options,
}

pub fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "AnalyserNode constructor requires 'new'.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    if let Some(node) = bind_node(scope, Some(args.this()), parsed.context, parsed.options) {
        moli_v8_util::apply_webidl_constructor_prototype_fallback(
            scope,
            node,
            args.new_target(),
            "AnalyserNode",
        );
        rv.set(node.into());
    }
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    PrototypeDeclaration::initialize_prototype_template(scope, prototype);
}

pub(super) fn create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let context = instance.target();
    let realm = context
        .get_creation_context(scope)
        .expect("Audio context realm");
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some(node) = bind_node(scope, None, context, Options::default()) {
        rv.set(node.into());
    }
}

fn bind_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: Option<v8::Local<'s, v8::Object>>,
    context: v8::Local<'s, v8::Object>,
    options: Options,
) -> Option<v8::Local<'s, v8::Object>> {
    let fft_size = options.fft_size.unwrap_or(2048);
    let min_decibels = options.min_decibels.unwrap_or(-100.0);
    let max_decibels = options.max_decibels.unwrap_or(-30.0);
    let smoothing = options.smoothing_time_constant.unwrap_or(0.8);
    if !validate_fft_size(scope, fft_size)
        || !validate_range(
            scope,
            min_decibels < max_decibels && (0.0..=1.0).contains(&smoothing),
        )
    {
        return None;
    }
    let node = ObjectDeclaration::new(f64::from(fft_size), min_decibels, max_decibels, smoothing)
        .bind_or_initialize(scope, receiver)
        .ok()?;
    graph::initialize_node(scope, node, context);
    node::apply_options(scope, node, options.node).then_some(node)
}

fn get_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let slot = args.data().to_rust_string_lossy(scope);
    if let Some(value) = get_private_value(scope, instance.target(), &slot) {
        rv.set(value);
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AnalyserNode")]
struct NumberArgs {
    #[webidl(required, converter = "double")]
    value: f64,
}

fn set_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<NumberArgs>(scope, &args) else {
        return;
    };
    let node = instance.target();
    let slot = args.data().to_rust_string_lossy(scope);
    let (slot, valid) = match slot.as_str() {
        MIN_DECIBELS => (
            MIN_DECIBELS,
            parsed.value < number(scope, node, MAX_DECIBELS),
        ),
        MAX_DECIBELS => (
            MAX_DECIBELS,
            parsed.value > number(scope, node, MIN_DECIBELS),
        ),
        _ => (SMOOTHING, (0.0..=1.0).contains(&parsed.value)),
    };
    if validate_range(scope, valid) {
        set_web_audio_number_slot(scope, node, slot, parsed.value);
    }
}

fn validate_range(scope: &mut v8::PinScope<'_, '_>, valid: bool) -> bool {
    if !valid {
        throw_dom_exception(
            scope,
            "IndexSizeError",
            1,
            "AnalyserNode value is out of range.",
        );
    }
    valid
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AnalyserNode.fftSize")]
struct FftSizeArgs {
    #[webidl(required)]
    value: u32,
}

fn set_fft_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<FftSizeArgs>(scope, &args) else {
        return;
    };
    if !validate_fft_size(scope, parsed.value) {
        return;
    }
    let size = f64::from(parsed.value);
    if size != number(scope, instance.target(), FFT_SIZE) {
        set_web_audio_number_slot(scope, instance.target(), FFT_SIZE, size);
        set_private_value(
            scope,
            instance.target(),
            SPECTRUM,
            v8::undefined(scope).into(),
        );
    }
}

fn validate_fft_size(scope: &mut v8::PinScope<'_, '_>, size: u32) -> bool {
    let valid = (32..=dsp::MAX_FFT_SIZE as u32).contains(&size) && size.is_power_of_two();
    if !valid {
        throw_dom_exception(
            scope,
            "IndexSizeError",
            1,
            "AnalyserNode.fftSize must be a power of two between 32 and 32768.",
        );
    }
    valid
}

fn get_bin_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    rv.set_uint32(number(scope, instance.target(), FFT_SIZE) as u32 / 2);
}

fn number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> f64 {
    web_audio_number_slot(scope, node, slot).expect("Analyser setting should be initialized")
}

pub(super) fn publish_waveform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    waveform: v8::Local<'s, v8::Value>,
) {
    set_private_value(scope, node, WAVEFORM, waveform);
    set_private_value(scope, node, SPECTRUM, v8::undefined(scope).into());
}

#[derive(Clone, Copy)]
enum Data {
    FloatFrequency,
    FloatTime,
    ByteFrequency,
    ByteTime,
}

fn get_float_frequency<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    copy_data(scope, instance.target(), &args, Data::FloatFrequency);
}

fn get_float_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    copy_data(scope, instance.target(), &args, Data::FloatTime);
}

fn get_byte_frequency<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    copy_data(scope, instance.target(), &args, Data::ByteFrequency);
}

fn get_byte_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    copy_data(scope, instance.target(), &args, Data::ByteTime);
}

fn data_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Float32Array>> {
    get_private_value(scope, node, slot).and_then(|value| v8::Local::try_from(value).ok())
}

fn read_sample(sample: &[Cell<u8>; SAMPLE_BYTES]) -> f32 {
    f32::from_ne_bytes(std::array::from_fn(|byte| sample[byte].get()))
}

fn current_spectrum<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    size: usize,
) -> Option<v8::Local<'s, v8::Float32Array>> {
    if let Some(cached) = data_view(scope, node, SPECTRUM) {
        return Some(cached);
    }
    let waveform = data_view(scope, node, WAVEFORM)?;
    let store = waveform
        .get_backing_store()
        .expect("Analyser waveform storage");
    let bytes = &store[store.len().saturating_sub(size * SAMPLE_BYTES)..];
    let samples: Vec<_> = bytes
        .as_chunks::<SAMPLE_BYTES>()
        .0
        .iter()
        .map(read_sample)
        .collect();
    let smoothing = number(scope, node, SMOOTHING);
    let data = buffer::sample_view(scope, dsp::spectrum(&samples, size, smoothing));
    set_private_value(scope, node, SPECTRUM, data.into());
    Some(data)
}

fn copy_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
    kind: Data,
) {
    let fft_size = number(scope, node, FFT_SIZE) as usize;
    let float = matches!(kind, Data::FloatFrequency | Data::FloatTime);
    let array: Option<v8::Local<v8::TypedArray>> = if float {
        v8::Local::<v8::Float32Array>::try_from(args.get(0))
            .ok()
            .map(Into::into)
    } else {
        v8::Local::<v8::Uint8Array>::try_from(args.get(0))
            .ok()
            .map(Into::into)
    };
    let Some(array) = array else {
        throw_type_error(
            scope,
            if float {
                "AnalyserNode data argument must be a Float32Array."
            } else {
                "AnalyserNode data argument must be a Uint8Array."
            },
        );
        return;
    };
    let Some(target) = array.get_backing_store() else {
        return;
    };
    if target.is_shared() || target.is_resizable_by_user_javascript() {
        throw_type_error(
            scope,
            "AnalyserNode data requires a non-shared, fixed-length buffer.",
        );
        return;
    }
    let frequency = matches!(kind, Data::FloatFrequency | Data::ByteFrequency);
    let limit = if frequency { fft_size / 2 } else { fft_size };
    let count = array.length().min(limit);
    if count == 0 {
        return;
    }
    let source = if frequency {
        current_spectrum(scope, node, fft_size)
    } else {
        data_view(scope, node, WAVEFORM)
    };
    let store = source.and_then(|source| source.get_backing_store());
    let available = store.as_ref().map_or(&[][..], |bytes| {
        &bytes[bytes.len().saturating_sub(limit * SAMPLE_BYTES)..]
    });
    let samples = available.as_chunks::<SAMPLE_BYTES>().0;
    let silence = if frequency { f32::NEG_INFINITY } else { 0.0 };
    let values =
        std::iter::repeat_n(silence, limit - samples.len()).chain(samples.iter().map(read_sample));
    let offset = array.byte_offset();
    if float {
        let bytes = &target[offset..offset + count * SAMPLE_BYTES];
        for (destination, sample) in bytes.as_chunks::<SAMPLE_BYTES>().0.iter().zip(values) {
            for (byte, value) in destination.iter().zip(sample.to_ne_bytes()) {
                byte.set(value);
            }
        }
    } else {
        let (min, scale) = if frequency {
            let min = number(scope, node, MIN_DECIBELS);
            (min, 255.0 / (number(scope, node, MAX_DECIBELS) - min))
        } else {
            (-1.0, 128.0)
        };
        for (destination, sample) in target[offset..offset + count].iter().zip(values) {
            destination.set(((f64::from(sample) - min) * scale) as u8);
        }
    }
}
