use super::*;

const GAIN: &str = "__moliGainNodeGain";

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::GainNode, require_prototype)]
struct GainNodeObjectDeclaration<'scope> {
    #[webapi(slot = GAIN)]
    gain: v8::Local<'scope, v8::Object>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::GainNode, enumerable, signature)]
struct GainNodePrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = gain)]
    gain: (),
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "GainOptions")]
struct GainOptions {
    #[webidl(inherit)]
    node: node::AudioNodeOptions,
    #[webidl(default = 1.0)]
    gain: f32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "GainNode")]
struct ConstructorArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::BaseAudioContext)]
    context: v8::Local<'s, v8::Object>,
    #[webidl(dictionary)]
    options: GainOptions,
}

pub fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "GainNode constructor requires 'new'.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    if bind_node(
        scope,
        Some(args.this()),
        parsed.context,
        parsed.options.gain,
    )
    .is_none()
        || !parsed.options.node.apply(scope, args.this())
    {
        return;
    }
    moli_v8_util::apply_webidl_constructor_prototype_fallback(
        scope,
        args.this(),
        args.new_target(),
        "GainNode",
    );
    rv.set(args.this().into());
}

pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    GainNodePrototypeDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

pub fn create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let context = instance.target();
    let realm = context
        .get_creation_context(scope)
        .expect("Audio context realm");
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some(node) = bind_node(scope, None, context, 1.0) {
        rv.set(node.into());
    }
}

fn bind_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: Option<v8::Local<'s, v8::Object>>,
    context: v8::Local<'s, v8::Object>,
    value: f32,
) -> Option<v8::Local<'s, v8::Object>> {
    let gain = audio_param(scope, context, 1.0, f32::MIN as f64, f32::MAX as f64);
    audio_param::set_value(scope, gain, value);
    let node = GainNodeObjectDeclaration::new(gain)
        .bind_or_initialize(scope, receiver)
        .ok()?;
    graph::initialize_node(scope, node, context);
    Some(node)
}

pub(super) fn gain_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    web_audio_object_slot(scope, node, GAIN).expect("GainNode gain parameter")
}

fn gain<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    if let Some(value) = get_private_value(scope, instance.target(), GAIN) {
        rv.set(value);
    }
}
