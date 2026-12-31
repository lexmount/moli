//! AudioParam-backed node interfaces, independent of the signal-processing backend.

use super::*;
use webidl::WebIdlDictionary;

const PARAM: &str = "__moliAudioNodePrimaryParam";

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DelayNode, enumerable, signature)]
struct DelayPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = param_getter)]
    delay_time: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::StereoPannerNode, enumerable, signature)]
struct StereoPannerPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = param_getter)]
    pan: (),
}

#[derive(Clone, Copy)]
enum Kind {
    Delay,
    StereoPanner,
}

impl Kind {
    fn interface(self) -> moli_webapi_declare::WebApiInterfaceDescriptor {
        match self {
            Self::Delay => web_api_interfaces::DelayNode::DESCRIPTOR,
            Self::StereoPanner => web_api_interfaces::StereoPannerNode::DESCRIPTOR,
        }
    }

    fn options_name(self) -> &'static str {
        match self {
            Self::Delay => "DelayOptions",
            Self::StereoPanner => "StereoPannerOptions",
        }
    }

    fn default_value(self) -> f64 {
        0.0
    }
}

pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    name: &str,
) {
    let prototype = template.prototype_template(scope);
    match name {
        "DelayNode" => DelayPrototypeDeclaration::initialize_prototype_template(scope, prototype),
        "StereoPannerNode" => {
            StereoPannerPrototypeDeclaration::initialize_prototype_template(scope, prototype)
        }
        _ => {}
    }
}

fn param_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(param) = get_private_value(scope, instance.target(), PARAM) {
        rv.set(param);
    }
}

struct Options {
    node: node::AudioNodeOptions,
    value: f64,
    max_delay: f64,
}

fn parse_options<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
    kind: Kind,
) -> Result<Options, webidl::WebIdlError> {
    let mut options = Options {
        node: node::AudioNodeOptions::default(),
        value: kind.default_value(),
        max_delay: 1.0,
    };
    let Some(object) =
        webidl::dictionary_value(value, webidl::Context::argument(kind.interface().name(), 2))?
    else {
        return Ok(options);
    };
    // Web IDL converts all inherited members first, then the derived members
    // in lexical order. AudioNode state constraints run after all conversions.
    options.node = node::AudioNodeOptions::parse_dictionary(scope, object)?;
    let prefix = kind.options_name();
    if matches!(kind, Kind::Delay) {
        options.value = webidl::optional_member_or::<webidl::Double>(
            scope,
            object,
            "delayTime",
            webidl::Context::member(prefix, "delayTime"),
            webidl::Double(0.0),
        )?
        .0;
        options.max_delay = webidl::optional_member_or::<webidl::Double>(
            scope,
            object,
            "maxDelayTime",
            webidl::Context::member(prefix, "maxDelayTime"),
            webidl::Double(1.0),
        )?
        .0;
    } else {
        let key = "pan";
        let context = webidl::Context::member(prefix, key);
        let value = webidl::optional_member_or::<webidl::Double>(
            scope,
            object,
            key,
            context,
            webidl::Double(options.value),
        )?
        .0 as f32;
        if !value.is_finite() {
            return Err(webidl::WebIdlError::cannot_convert(context, "float"));
        }
        options.value = f64::from(value);
    }
    Ok(options)
}

fn initialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Object>,
    kind: Kind,
    options: Options,
) -> bool {
    if matches!(kind, Kind::Delay) && !(options.max_delay > 0.0 && options.max_delay < 180.0) {
        throw_dom_exception(
            scope,
            "NotSupportedError",
            9,
            "Maximum delay time must be greater than zero and less than 180 seconds.",
        );
        return false;
    }
    graph::initialize_node(scope, node, context);
    if !node::apply_options(scope, node, options.node) {
        return false;
    }
    let (min, max) = match kind {
        Kind::Delay => (0.0, f64::from(options.max_delay as f32)),
        Kind::StereoPanner => (-1.0, 1.0),
    };
    let param = audio_param(scope, context, kind.default_value(), min, max);
    let value = f64::from(options.value as f32).clamp(min, max);
    audio_param::set_value(scope, param, value as f32);
    set_private_value(scope, node, PARAM, param.into());
    if matches!(kind, Kind::Delay) {
        graph::mark_unsupported_processor(scope, node);
    }
    true
}

pub(super) fn stereo_pan_parameter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Object> {
    web_audio_object_slot(scope, node, PARAM).expect("StereoPannerNode pan parameter")
}

fn construct<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
    kind: Kind,
) {
    let Some(context) = node::constructor_context(scope, &args) else {
        return;
    };
    let options = match parse_options(scope, args.get(1), kind) {
        Ok(options) => options,
        Err(error) => {
            webidl::throw_error(scope, &error);
            return;
        }
    };
    let node = args.this();
    kind.interface()
        .initialize(scope, node)
        .expect("Audio node brand should initialize");
    if initialize(scope, node, context, kind, options) {
        rv.set(node.into());
    }
}

pub fn delay_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    construct(scope, args, rv, Kind::Delay);
}

pub fn stereo_panner_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    construct(scope, args, rv, Kind::StereoPanner);
}

fn create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'s>,
    kind: Kind,
    max_delay: f64,
) {
    let realm = context
        .get_creation_context(scope)
        .expect("Audio context realm");
    let scope = &mut v8::ContextScope::new(scope, realm);
    let Ok(node) = kind.interface().new_instance(scope) else {
        return;
    };
    let options = Options {
        node: node::AudioNodeOptions::default(),
        value: kind.default_value(),
        max_delay,
    };
    if initialize(scope, node, context, kind, options) {
        rv.set(node.into());
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "BaseAudioContext.createDelay")]
struct DelayArgs {
    #[webidl(converter = "double", default = 1.0)]
    max_delay_time: f64,
}

pub fn create_delay<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<DelayArgs>(scope, &args) else {
        return;
    };
    create(
        scope,
        instance.target(),
        rv,
        Kind::Delay,
        parsed.max_delay_time,
    );
}

pub fn create_stereo_panner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    create(scope, instance.target(), rv, Kind::StereoPanner, 1.0);
}
