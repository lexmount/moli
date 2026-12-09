use super::*;
use webidl::WebIdlEnum;

const PANNING_MODEL: &str = "panningModel";
const DISTANCE_MODEL: &str = "distanceModel";
const REF_DISTANCE: &str = "refDistance";
const MAX_DISTANCE: &str = "maxDistance";
const ROLLOFF_FACTOR: &str = "rolloffFactor";
const CONE_INNER_ANGLE: &str = "coneInnerAngle";
const CONE_OUTER_ANGLE: &str = "coneOuterAngle";
const CONE_OUTER_GAIN: &str = "coneOuterGain";
const POSITION: [&str; 3] = ["positionX", "positionY", "positionZ"];
const ORIENTATION: [&str; 3] = ["orientationX", "orientationY", "orientationZ"];

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::PannerNode, enumerable)]
struct PrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = set_enum, data = v8str(scope, PANNING_MODEL))]
    panning_model: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = set_enum, data = v8str(scope, DISTANCE_MODEL))]
    distance_model: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, "positionX"))]
    position_x: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, "positionY"))]
    position_y: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, "positionZ"))]
    position_z: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, "orientationX"))]
    orientation_x: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, "orientationY"))]
    orientation_y: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, data = v8str(scope, "orientationZ"))]
    orientation_z: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = set_number, data = v8str(scope, REF_DISTANCE))]
    ref_distance: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = set_number, data = v8str(scope, MAX_DISTANCE))]
    max_distance: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = set_number, data = v8str(scope, ROLLOFF_FACTOR))]
    rolloff_factor: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = set_number, data = v8str(scope, CONE_INNER_ANGLE))]
    cone_inner_angle: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = set_number, data = v8str(scope, CONE_OUTER_ANGLE))]
    cone_outer_angle: (),
    #[webapi(accessor_property, resolved_getter = slot_getter, resolved_setter = set_number, data = v8str(scope, CONE_OUTER_GAIN))]
    cone_outer_gain: (),
    #[webapi(method, length = 3, resolved_callback = set_position)]
    set_position: (),
    #[webapi(method, length = 3, resolved_callback = set_orientation)]
    set_orientation: (),
}

#[derive(Clone, Copy, Default, WebIdlEnum)]
#[webidl(name = "PanningModelType")]
enum PanningModel {
    #[default]
    #[webidl(token = "equalpower")]
    EqualPower,
    #[webidl(token = "HRTF")]
    Hrtf,
}

impl PanningModel {
    fn token(self) -> &'static str {
        match self {
            Self::EqualPower => "equalpower",
            Self::Hrtf => "HRTF",
        }
    }
}

#[derive(Clone, Copy, Default, WebIdlEnum)]
#[webidl(name = "DistanceModelType")]
enum DistanceModel {
    Linear,
    #[default]
    Inverse,
    Exponential,
}

impl DistanceModel {
    fn token(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Inverse => "inverse",
            Self::Exponential => "exponential",
        }
    }
}

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "PannerOptions")]
struct Options {
    #[webidl(inherit)]
    node: node::AudioNodeOptions,
    #[webidl(converter = "enum")]
    panning_model: Option<PanningModel>,
    #[webidl(converter = "enum")]
    distance_model: Option<DistanceModel>,
    position_x: Option<f32>,
    position_y: Option<f32>,
    position_z: Option<f32>,
    orientation_x: Option<f32>,
    orientation_y: Option<f32>,
    orientation_z: Option<f32>,
    #[webidl(converter = "double")]
    ref_distance: Option<f64>,
    #[webidl(converter = "double")]
    max_distance: Option<f64>,
    #[webidl(converter = "double")]
    rolloff_factor: Option<f64>,
    #[webidl(converter = "double")]
    cone_inner_angle: Option<f64>,
    #[webidl(converter = "double")]
    cone_outer_angle: Option<f64>,
    #[webidl(converter = "double")]
    cone_outer_gain: Option<f64>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PannerNode")]
struct ConstructorArgs<'s> {
    #[webidl(required, interface = web_api_interfaces::BaseAudioContext)]
    context: v8::Local<'s, v8::Object>,
    #[webidl(dictionary)]
    options: Options,
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    PrototypeDeclaration::initialize_prototype_template(scope, template.prototype_template(scope));
}

pub fn constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if !args.is_construct_call() {
        throw_type_error(scope, "PannerNode constructor requires 'new'.");
        return;
    }
    let Some(parsed) = webidl::parse_args::<ConstructorArgs>(scope, &args) else {
        return;
    };
    web_api_interfaces::PannerNode::DESCRIPTOR
        .initialize(scope, args.this())
        .expect("PannerNode brand");
    if initialize(scope, args.this(), parsed.context, parsed.options) {
        moli_v8_util::apply_webidl_constructor_prototype_fallback(
            scope,
            args.this(),
            args.new_target(),
            "PannerNode",
        );
        rv.set(args.this().into());
    }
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
    let Ok(node) = web_api_interfaces::PannerNode::DESCRIPTOR.new_instance(scope) else {
        return;
    };
    if initialize(scope, node, context, Options::default()) {
        rv.set(node.into());
    }
}

fn initialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    context: v8::Local<'s, v8::Object>,
    options: Options,
) -> bool {
    graph::initialize_node(scope, node, context);
    if !options.node.apply(scope, node) {
        return false;
    }
    for (name, value) in [
        (REF_DISTANCE, options.ref_distance.unwrap_or(1.0)),
        (MAX_DISTANCE, options.max_distance.unwrap_or(10000.0)),
        (ROLLOFF_FACTOR, options.rolloff_factor.unwrap_or(1.0)),
        (CONE_INNER_ANGLE, options.cone_inner_angle.unwrap_or(360.0)),
        (CONE_OUTER_ANGLE, options.cone_outer_angle.unwrap_or(360.0)),
        (CONE_OUTER_GAIN, options.cone_outer_gain.unwrap_or(0.0)),
    ] {
        if !apply_number(scope, node, name, value) {
            return false;
        }
    }
    for (name, default, value) in [
        (POSITION[0], 0.0, options.position_x),
        (POSITION[1], 0.0, options.position_y),
        (POSITION[2], 0.0, options.position_z),
        (ORIENTATION[0], 1.0, options.orientation_x),
        (ORIENTATION[1], 0.0, options.orientation_y),
        (ORIENTATION[2], 0.0, options.orientation_z),
    ] {
        let param = audio_param(scope, context, default, f32::MIN as f64, f32::MAX as f64);
        if let Some(value) = value {
            audio_param::set_value(scope, param, value);
        }
        set_private_value(scope, node, name, param.into());
    }
    let panning = v8str(scope, options.panning_model.unwrap_or_default().token());
    set_private_value(scope, node, PANNING_MODEL, panning.into());
    let distance = v8str(scope, options.distance_model.unwrap_or_default().token());
    set_private_value(scope, node, DISTANCE_MODEL, distance.into());
    true
}

fn slot_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let name = args.data().to_rust_string_lossy(scope);
    rv.set(get_private_value(scope, instance.target(), &name).expect("PannerNode slot"));
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PannerNode")]
struct EnumArg {
    #[webidl(required)]
    value: String,
}

fn set_enum<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<EnumArg>(scope, &args) else {
        return;
    };
    let name = args.data().to_rust_string_lossy(scope);
    let token = if name == PANNING_MODEL {
        PanningModel::parse_token(&parsed.value).map(PanningModel::token)
    } else {
        DistanceModel::parse_token(&parsed.value).map(DistanceModel::token)
    };
    if let Some(token) = token {
        let value = v8str(scope, token);
        set_private_value(scope, instance.target(), &name, value.into());
    }
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PannerNode")]
struct NumberArg {
    #[webidl(required, converter = "double")]
    value: f64,
}

fn set_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    if let Some(parsed) = webidl::parse_args::<NumberArg>(scope, &args) {
        let name = args.data().to_rust_string_lossy(scope);
        apply_number(scope, instance.target(), &name, parsed.value);
    }
}

fn apply_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    name: &str,
    value: f64,
) -> bool {
    match name {
        REF_DISTANCE | ROLLOFF_FACTOR if value < 0.0 => {
            throw_range_error(scope, "The distance and rolloff must be nonnegative.");
            return false;
        }
        MAX_DISTANCE if value <= 0.0 => {
            throw_range_error(scope, "The maximum distance must be positive.");
            return false;
        }
        CONE_OUTER_GAIN if !(0.0..=1.0).contains(&value) => {
            throw_dom_exception(
                scope,
                "InvalidStateError",
                11,
                "The cone gain must be between zero and one.",
            );
            return false;
        }
        _ => {}
    }
    let value = v8::Number::new(scope, value);
    set_private_value(scope, node, name, value.into());
    true
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "PannerNode")]
struct Coordinates {
    #[webidl(required)]
    x: f32,
    #[webidl(required)]
    y: f32,
    #[webidl(required)]
    z: f32,
}

fn set_position<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    set_coordinates(scope, instance.target(), &args, POSITION);
}

fn set_orientation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'s>,
) {
    set_coordinates(scope, instance.target(), &args, ORIENTATION);
}

fn set_coordinates<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
    names: [&'static str; 3],
) {
    let Some(parsed) = webidl::parse_args::<Coordinates>(scope, args) else {
        return;
    };
    let parameters =
        names.map(|name| web_audio_object_slot(scope, node, name).expect("PannerNode parameter"));
    audio_param::set_spatial_values(scope, parameters, [parsed.x, parsed.y, parsed.z]);
}

pub(super) fn render_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> [v8::Local<'s, v8::Object>; 15] {
    let context = graph::node_context(scope, node).expect("PannerNode context");
    let listener = listener::get_or_create(scope, context);
    let mut parameters = [node; 15];
    for (slot, name) in parameters
        .iter_mut()
        .zip(POSITION.into_iter().chain(ORIENTATION))
    {
        *slot = web_audio_object_slot(scope, node, name).expect("PannerNode parameter");
    }
    parameters[6..].copy_from_slice(&listener::render_parameters(scope, listener));
    parameters
}

pub(super) fn settings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node: v8::Local<'s, v8::Object>,
) -> dsp::PannerSettings {
    let panning_model = get_private_value(scope, node, PANNING_MODEL)
        .expect("PannerNode panning model")
        .to_rust_string_lossy(scope);
    let panning_model =
        match PanningModel::parse_token(&panning_model).expect("PannerNode panning model") {
            PanningModel::EqualPower => dsp::PanningModel::EqualPower,
            PanningModel::Hrtf => dsp::PanningModel::Hrtf,
        };
    let model = get_private_value(scope, node, DISTANCE_MODEL)
        .expect("PannerNode distance model")
        .to_rust_string_lossy(scope);
    let distance_model =
        match DistanceModel::parse_token(&model).expect("PannerNode distance model") {
            DistanceModel::Linear => dsp::DistanceModel::Linear,
            DistanceModel::Inverse => dsp::DistanceModel::Inverse,
            DistanceModel::Exponential => dsp::DistanceModel::Exponential,
        };
    let mut number =
        |name| web_audio_number_slot(scope, node, name).expect("PannerNode numeric setting");
    dsp::PannerSettings {
        panning_model,
        distance_model,
        ref_distance: number(REF_DISTANCE),
        max_distance: number(MAX_DISTANCE),
        rolloff_factor: number(ROLLOFF_FACTOR),
        cone_inner_angle: number(CONE_INNER_ANGLE),
        cone_outer_angle: number(CONE_OUTER_ANGLE),
        cone_outer_gain: number(CONE_OUTER_GAIN),
    }
}
