use super::*;

const THRESHOLD: &str = "__moliCompressorThreshold";
const KNEE: &str = "__moliCompressorKnee";
const RATIO: &str = "__moliCompressorRatio";
const ATTACK: &str = "__moliCompressorAttack";
const RELEASE: &str = "__moliCompressorRelease";
const REDUCTION: &str = "__moliDynamicsCompressorReduction";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DynamicsCompressorNode, require_prototype)]
struct ObjectDeclaration<'scope> {
    #[webapi(slot = THRESHOLD)]
    threshold: v8::Local<'scope, v8::Object>,
    #[webapi(slot = KNEE)]
    knee: v8::Local<'scope, v8::Object>,
    #[webapi(slot = RATIO)]
    ratio: v8::Local<'scope, v8::Object>,
    #[webapi(slot = ATTACK)]
    attack: v8::Local<'scope, v8::Object>,
    #[webapi(slot = RELEASE)]
    release: v8::Local<'scope, v8::Object>,
    #[webapi(slot = REDUCTION)]
    reduction: f64,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DynamicsCompressorNode, signature, enumerable)]
struct PrototypeDeclaration {
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, THRESHOLD))]
    threshold: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, KNEE))]
    knee: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, RATIO))]
    ratio: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, ATTACK))]
    attack: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, RELEASE))]
    release: (),
    #[webapi(accessor_property, getter = slot_getter, data = v8str(scope, REDUCTION))]
    reduction: (),
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "DynamicsCompressorOptions")]
struct Options {
    #[webidl(inherit)]
    node: node::AudioNodeOptions,
    attack: Option<f32>,
    knee: Option<f32>,
    ratio: Option<f32>,
    release: Option<f32>,
    threshold: Option<f32>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DynamicsCompressorNode")]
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
        throw_type_error(scope, "DynamicsCompressorNode constructor requires 'new'.");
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
            "DynamicsCompressorNode",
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
    let [threshold, knee, ratio, attack, release] = [
        (options.threshold, -24.0, -100.0, 0.0),
        (options.knee, 30.0, 0.0, 40.0),
        (options.ratio, 12.0, 1.0, 20.0),
        (options.attack, 0.003, 0.0, 1.0),
        (options.release, 0.25, 0.0, 1.0),
    ]
    .map(|(value, default, min, max)| {
        let param = audio_param(scope, context, default, min, max);
        if let Some(value) = value {
            audio_param::set_value(scope, param, value);
        }
        audio_param::initialize_rate(scope, param, "k-rate", true);
        param
    });
    let node = ObjectDeclaration::new(threshold, knee, ratio, attack, release, 0.0)
        .bind_or_initialize(scope, receiver)
        .ok()?;
    graph::initialize_node(scope, node, context);
    node::apply_options(scope, node, options.node).then_some(node)
}

fn slot_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let slot = args.data().to_rust_string_lossy(scope);
    if let Some(value) = get_private_value(scope, args.this(), &slot) {
        rv.set(value);
    }
}

pub(super) fn render_compressor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    rate: f64,
) -> dsp::Compressor {
    dsp::Compressor::new(
        render_parameters(scope, node).map(|param| audio_param::render_value(scope, param, rate)),
    )
}

pub(super) fn render_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> [v8::Local<'s, v8::Object>; 5] {
    [THRESHOLD, KNEE, RATIO, ATTACK, RELEASE]
        .map(|slot| web_audio_object_slot(scope, node, slot).expect("Compressor parameter"))
}

pub(super) fn publish_reduction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    reduction: f64,
) {
    set_web_audio_number_slot(scope, node, REDUCTION, reduction);
}
