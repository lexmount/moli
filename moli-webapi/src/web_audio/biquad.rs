use super::*;
use dsp::{BiquadFilterType, BiquadFrequencyResponse};
use webidl::WebIdlEnum;

const TYPE: &str = "__moliBiquadType";
const TYPE_REVISION: &str = "__moliBiquadTypeRevision";
const FREQUENCY: &str = "__moliBiquadFrequency";
const DETUNE: &str = "__moliBiquadDetune";
const Q: &str = "__moliBiquadQ";
const GAIN: &str = "__moliBiquadGain";

const DEFAULT_FREQUENCY: f32 = 350.0;
const DEFAULT_Q: f32 = 1.0;

#[derive(Clone, Copy, Default, webidl::WebIdlEnum)]
#[webidl(name = "BiquadFilterType", parse_with = Self::parse)]
struct Kind(BiquadFilterType);

impl Kind {
    const VALUES: [(&'static str, BiquadFilterType); 8] = [
        ("lowpass", BiquadFilterType::Lowpass),
        ("highpass", BiquadFilterType::Highpass),
        ("bandpass", BiquadFilterType::Bandpass),
        ("lowshelf", BiquadFilterType::Lowshelf),
        ("highshelf", BiquadFilterType::Highshelf),
        ("peaking", BiquadFilterType::Peaking),
        ("notch", BiquadFilterType::Notch),
        ("allpass", BiquadFilterType::Allpass),
    ];

    fn parse(value: &str) -> Option<Self> {
        Self::VALUES
            .into_iter()
            .find_map(|(token, kind)| (token == value).then_some(Self(kind)))
    }

    fn token(self) -> &'static str {
        Self::VALUES
            .into_iter()
            .find_map(|(token, kind)| (kind == self.0).then_some(token))
            .expect("Biquad filter type should have a WebIDL token")
    }
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::BiquadFilterNode, require_prototype)]
struct BiquadFilterNodeObjectDeclaration<'scope> {
    #[webapi(slot = TYPE)]
    kind: &'static str,
    #[webapi(slot = FREQUENCY)]
    frequency: v8::Local<'scope, v8::Object>,
    #[webapi(slot = DETUNE)]
    detune: v8::Local<'scope, v8::Object>,
    #[webapi(slot = Q)]
    q: v8::Local<'scope, v8::Object>,
    #[webapi(slot = GAIN)]
    gain: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::BiquadFilterNode, enumerable)]
struct BiquadFilterNodePrototypeDeclaration {
    #[webapi(accessor_property = "type", resolved_getter = slot_getter, resolved_setter = type_setter, data = v8str(scope, TYPE))]
    kind: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, FREQUENCY))]
    frequency: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, DETUNE))]
    detune: (),
    #[webapi(accessor_property = "Q", resolved_getter = slot_getter, data = v8str(scope, Q))]
    q: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, GAIN))]
    gain: (),
    #[webapi(method, length = 3, resolved_callback = get_frequency_response)]
    get_frequency_response: (),
}

pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    BiquadFilterNodePrototypeDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "BiquadFilterOptions")]
struct Options {
    #[webidl(inherit)]
    node: node::AudioNodeOptions,
    #[webidl(default = DEFAULT_FREQUENCY)]
    frequency: f32,
    #[webidl(default = 0.0)]
    detune: f32,
    #[webidl(name = "Q", default = DEFAULT_Q)]
    q: f32,
    #[webidl(default = 0.0)]
    gain: f32,
    #[webidl(name = "type", converter = "enum", default = Kind::default())]
    kind: Kind,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            node: node::AudioNodeOptions::default(),
            frequency: DEFAULT_FREQUENCY,
            detune: 0.0,
            q: DEFAULT_Q,
            gain: 0.0,
            kind: Kind::default(),
        }
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "BiquadFilterNode")]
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
        throw_type_error(scope, "BiquadFilterNode constructor requires 'new'.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    if bind_node(scope, Some(args.this()), parsed.context, parsed.options).is_some() {
        moli_v8_util::apply_webidl_constructor_prototype_fallback(
            scope,
            args.this(),
            args.new_target(),
            "BiquadFilterNode",
        );
        rv.set(args.this().into());
    }
}

pub fn create_biquad_filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let context = instance.target();
    let realm = context
        .get_creation_context(scope)
        .expect("Audio context should have a creation realm");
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
    let nyquist = audio_context_sample_rate(scope, context) / 2.0;
    let frequency = audio_param(scope, context, f64::from(DEFAULT_FREQUENCY), 0.0, nyquist);
    let detune = detune_param(scope, context);
    let q = audio_param(
        scope,
        context,
        f64::from(DEFAULT_Q),
        f64::from(f32::MIN),
        f64::from(f32::MAX),
    );
    let gain_max = (40.0_f32 * f32::MAX.log10()) as f64;
    let gain = audio_param(scope, context, 0.0, f64::from(f32::MIN), gain_max);
    for (param, value) in [
        (frequency, options.frequency),
        (detune, options.detune),
        (q, options.q),
        (gain, options.gain),
    ] {
        audio_param::set_value(scope, param, value);
    }
    let node =
        BiquadFilterNodeObjectDeclaration::new(options.kind.token(), frequency, detune, q, gain)
            .bind_or_initialize(scope, receiver)
            .ok()?;
    graph::initialize_node(scope, node, context);
    options.node.apply(scope, node).then_some(node)
}

fn slot_getter<'s>(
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
#[webidl(prefix = "BiquadFilterNode.type")]
struct TypeArgs {
    #[webidl(required)]
    value: String,
}

fn type_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<TypeArgs>(scope, &args) else {
        return;
    };
    // An enum attribute ignores invalid tokens after string conversion.
    if let Some(kind) = Kind::parse_token(&parsed.value) {
        let token = v8str(scope, kind.token());
        let node = instance.target();
        if get_private_value(scope, node, TYPE)
            .is_some_and(|previous| previous.strict_equals(token.into()))
        {
            return;
        }
        let revision = web_audio_number_slot(scope, node, TYPE_REVISION).unwrap_or(0.0);
        set_private_value(scope, node, TYPE, token.into());
        set_web_audio_number_slot(scope, node, TYPE_REVISION, revision + 1.0);
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "BiquadFilterNode.getFrequencyResponse")]
struct ResponseArgs<'s> {
    #[webidl(required, with = float32_array)]
    frequencies: v8::Local<'s, v8::Float32Array>,
    #[webidl(required, with = float32_array)]
    magnitudes: v8::Local<'s, v8::Float32Array>,
    #[webidl(required, with = float32_array)]
    phases: v8::Local<'s, v8::Float32Array>,
}

fn float32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    index: i32,
) -> Result<v8::Local<'s, v8::Float32Array>, webidl::WebIdlError> {
    buffer::float32_array_value(
        scope,
        args.get(index),
        webidl::Context::argument("BiquadFilterNode.getFrequencyResponse", index as usize + 1),
    )
}

fn render_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> BiquadFilterType {
    let token = get_private_value(scope, node, TYPE).expect("BiquadFilterNode type");
    Kind::parse_token(&token.to_rust_string_lossy(scope))
        .expect("BiquadFilterNode type token")
        .0
}

pub(super) fn render_biquad<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    parameters: [dsp::Param; 4],
) -> dsp::Biquad {
    let revision = web_audio_number_slot(scope, node, TYPE_REVISION).unwrap_or(0.0) as u64;
    dsp::Biquad::new(render_type(scope, node), parameters, revision)
}

pub(super) fn render_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> [v8::Local<'s, v8::Object>; 4] {
    [FREQUENCY, DETUNE, Q, GAIN]
        .map(|slot| web_audio_object_slot(scope, node, slot).expect("BiquadFilterNode AudioParam"))
}

fn get_frequency_response<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(parsed) = webidl::parse_args::<ResponseArgs>(scope, &args) else {
        return;
    };
    let Some(arrays) = filter_response::ResponseArrays::nonempty(
        scope,
        parsed.frequencies,
        parsed.magnitudes,
        parsed.phases,
    ) else {
        return;
    };
    let node = instance.target();
    let context = graph::node_context(scope, node).expect("BiquadFilterNode context");
    let [frequency, detune, q, gain] =
        render_parameters(scope, node).map(|param| audio_param::intrinsic_value(scope, param));
    let response = BiquadFrequencyResponse::new(
        render_type(scope, node),
        audio_context_sample_rate(scope, context),
        frequency,
        detune,
        q,
        gain,
    );
    arrays.write(|frequency| response.at(frequency));
}
