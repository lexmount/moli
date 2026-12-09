use super::*;
use crate::webidl_iterator::{
    MaplikeWebIdlIteratorMethod, call_live_maplike_webidl_for_each,
    new_live_maplike_webidl_iterator,
};
use webidl::WebIdlEnumSnapshot;

const BACKING: &str = "__moliAudioParamMapBacking";
pub const NODE_PARAMETERS: &str = "__moliAudioWorkletNodeParameters";

#[derive(Clone, Copy, webidl::WebIdlEnum)]
#[webidl(name = "AutomationRate")]
enum AutomationRate {
    #[webidl(token = "a-rate")]
    Audio,
    #[webidl(token = "k-rate")]
    Control,
}

#[derive(webidl::WebIdlDictionary)]
#[webidl(prefix = "AudioParamDescriptor", snapshot)]
pub struct AudioParamDescriptor {
    #[webidl(required, converter = "dom_string16")]
    pub name: Vec<u16>,
    #[webidl(default = 0.0)]
    pub default_value: f32,
    #[webidl(default = f32::MIN)]
    pub min_value: f32,
    #[webidl(default = f32::MAX)]
    pub max_value: f32,
    #[webidl(converter = "enum", default = AutomationRate::Audio)]
    automation_rate: AutomationRate,
}

pub type ParameterData = webidl::Record<webidl::DomString16, webidl::Double>;

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::AudioParamMap, require_prototype)]
struct MapObject<'s> {
    #[webapi(slot = BACKING)]
    backing: v8::Local<'s, v8::Map>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParamMap lookup")]
struct KeyArgs {
    #[webidl(converter = "dom_string16", default = "undefined".encode_utf16().collect::<Vec<_>>())]
    key: Vec<u16>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "AudioParamMap.forEach")]
struct ForEachArgs<'s> {
    #[webidl(required)]
    callback: v8::Local<'s, v8::Value>,
    #[webidl(default = v8::undefined(scope).into())]
    this_arg: v8::Local<'s, v8::Value>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::AudioParamMap, enumerable)]
struct Prototype {
    #[webapi(accessor_property, getter = size)]
    size: (),
    #[webapi(method, length = 1, callback = get)]
    get: (),
    #[webapi(method, length = 1, callback = has)]
    has: (),
    #[webapi(method, length = 0, callback = entries)]
    entries: (),
    #[webapi(method, length = 0, callback = keys)]
    keys: (),
    #[webapi(method, length = 0, callback = values)]
    values: (),
    #[webapi(method, length = 1, callback = for_each)]
    for_each: (),
    #[webapi(alias = "entries", symbol = "iterator")]
    iterator: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    prototype: v8::Local<'s, v8::ObjectTemplate>,
) {
    Prototype::initialize_prototype_template(scope, prototype);
}

pub fn new<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    context: v8::Local<'s, v8::Object>,
    descriptors: &[webidl::Dictionary<AudioParamDescriptor>],
    values: Option<&ParameterData>,
) -> Option<v8::Local<'s, v8::Object>> {
    let map = v8::Map::new(scope);
    for webidl::Dictionary(descriptor) in descriptors {
        let name =
            v8::String::new_from_two_byte(scope, &descriptor.name, v8::NewStringType::Normal)?;
        let param = audio_param::audio_param(
            scope,
            context,
            f64::from(descriptor.default_value),
            f64::from(descriptor.min_value),
            f64::from(descriptor.max_value),
        );
        audio_param::initialize_rate(
            scope,
            param,
            descriptor.automation_rate.snapshot_token(),
            false,
        );
        map.set(scope, name.into(), param.into())?;
    }
    if let Some(values) = values {
        for (name, value) in &values.0 {
            let name = v8::String::new_from_two_byte(scope, &name.0, v8::NewStringType::Normal)?;
            if let Ok(param) = v8::Local::<v8::Object>::try_from(map.get(scope, name.into())?) {
                let value = value.0 as f32;
                if !value.is_finite() {
                    throw_type_error(scope, "AudioParam initial value must be a finite float.");
                    return None;
                }
                audio_param::set_value(scope, param, value);
            }
        }
    }
    MapObject::new(map).bind(scope).ok()
}

pub(super) fn backing<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Map> {
    let receiver = moli_webapi_declare::web_api_object_target(scope, receiver)
        .expect("validated AudioParamMap receiver");
    let value = get_private_value(scope, receiver, BACKING).expect("AudioParamMap backing");
    v8::Local::<v8::Map>::try_from(value).expect("AudioParamMap backing is a Map")
}

fn size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let size = backing(scope, args.this()).size();
    rv.set_double(size as f64);
}

fn key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Option<v8::Local<'s, v8::String>> {
    let parsed = webidl::parse_args::<KeyArgs>(scope, args)?;
    v8::String::new_from_two_byte(scope, &parsed.key, v8::NewStringType::Normal)
}

fn get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(key) = key(scope, &args)
        && let Some(value) = backing(scope, args.this()).get(scope, key.into())
    {
        rv.set(value);
    }
}

fn has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    if let Some(key) = key(scope, &args)
        && let Some(value) = backing(scope, args.this()).has(scope, key.into())
    {
        rv.set_bool(value);
    }
}

fn for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s>,
) {
    let Some(parsed) = webidl::parse_args::<ForEachArgs>(scope, &args) else {
        return;
    };
    let map = backing(scope, args.this());
    if let Some(value) = call_live_maplike_webidl_for_each(
        scope,
        map,
        args.this(),
        parsed.callback,
        parsed.this_arg,
        "AudioParamMap.forEach",
    ) {
        rv.set(value);
    }
}

fn iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    mut rv: v8::ReturnValue<'s>,
    method: MaplikeWebIdlIteratorMethod,
) {
    let map = backing(scope, receiver);
    if let Some(iterator) = new_live_maplike_webidl_iterator(scope, map, method) {
        rv.set(iterator.into());
    }
}

fn entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    iterator(scope, args.this(), rv, MaplikeWebIdlIteratorMethod::Entries);
}

fn keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    iterator(scope, args.this(), rv, MaplikeWebIdlIteratorMethod::Keys);
}

fn values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'s>,
) {
    iterator(scope, args.this(), rv, MaplikeWebIdlIteratorMethod::Values);
}
