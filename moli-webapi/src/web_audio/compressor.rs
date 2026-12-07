use super::*;

const THRESHOLD: &str = "__moliCompressorThreshold";
const KNEE: &str = "__moliCompressorKnee";
const RATIO: &str = "__moliCompressorRatio";
const ATTACK: &str = "__moliCompressorAttack";
const RELEASE: &str = "__moliCompressorRelease";
const REDUCTION: &str = "__moliDynamicsCompressorReduction";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DynamicsCompressorNode)]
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
#[webapi(interface = web_api_interfaces::DynamicsCompressorNode, enumerable)]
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

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    PrototypeDeclaration::initialize_prototype_template(scope, prototype);
}

pub(super) fn create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let context = args.this();
    let realm = context
        .get_creation_context(scope)
        .expect("Audio context realm");
    let scope = &mut v8::ContextScope::new(scope, realm);
    let [threshold, knee, ratio, attack, release] = [
        (-24.0, -100.0, 0.0),
        (30.0, 0.0, 40.0),
        (12.0, 1.0, 20.0),
        (0.003, 0.0, 1.0),
        (0.25, 0.0, 1.0),
    ]
    .map(|(value, min, max)| {
        let param = audio_param(scope, value, min, max);
        audio_param::initialize_rate(scope, param, "k-rate", true);
        param
    });
    let node = ObjectDeclaration::new(threshold, knee, ratio, attack, release, 0.0)
        .bind(scope)
        .expect("DynamicsCompressorNode declaration should bind");
    graph::initialize_node(scope, node, context);
    rv.set(node.into());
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
