use super::bind_event_for_interface;
use super::state::{event_private_value, new_progress_event_state};
use crate::interfaces as web_api_interfaces;
use moli_v8_util::throw_type_error;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;
use webidl::WebIdlDictionarySerialize;

const PROGRESS_EVENT_LENGTH_COMPUTABLE_SLOT: &str = "__lmProgressEventLengthComputable";
const PROGRESS_EVENT_LOADED_SLOT: &str = "__lmProgressEventLoaded";
const PROGRESS_EVENT_TOTAL_SLOT: &str = "__lmProgressEventTotal";

#[derive(Default, webidl::WebIdlDictionary)]
#[webidl(prefix = "ProgressEventInit", snapshot)]
struct ProgressEventInitArgs {
    #[webidl(inherit)]
    base: super::init::EventInit,
    #[webidl(default = false)]
    #[webidl(snapshot_slot = PROGRESS_EVENT_LENGTH_COMPUTABLE_SLOT)]
    length_computable: bool,
    #[webidl(default = 0.0)]
    #[webidl(snapshot_slot = PROGRESS_EVENT_LOADED_SLOT)]
    loaded: f64,
    #[webidl(default = 0.0)]
    #[webidl(snapshot_slot = PROGRESS_EVENT_TOTAL_SLOT)]
    total: f64,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "ProgressEvent")]
struct ProgressEventConstructorArgs {
    #[webidl(
        required,
        converter = "raw",
        missing_message = "Failed to construct 'ProgressEvent': 1 argument required, but only 0 present."
    )]
    event_type: webidl::DomString16,
    #[webidl(dictionary)]
    init: ProgressEventInitArgs,
}

pub fn construct_native_progress_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    length_computable: bool,
    loaded: f64,
    total: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    let event_type = moli_v8_util::v8_string(scope, event_type)?;
    let init = ProgressEventInitArgs {
        length_computable,
        loaded,
        total,
        ..Default::default()
    };
    init.bind(scope, event_type, None)
}

impl ProgressEventInitArgs {
    fn bind<'s>(
        &self,
        scope: &mut v8::PinScope<'s, '_>,
        event_type: v8::Local<'s, v8::String>,
        receiver: Option<v8::Local<'s, v8::Object>>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        // Only the native factory allocates a new wrapper. A JS constructor
        // supplies its untrusted receiver, preserving any subclass prototype.
        let trusted = receiver.is_none();
        let state = new_progress_event_state(scope, event_type, &self.base, trusted)?;
        self.initialize_own_snapshot(scope, state)?;
        bind_event_for_interface(
            scope,
            receiver,
            state,
            web_api_interfaces::ProgressEvent::DESCRIPTOR,
        )
    }
}

pub fn progress_event_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'ProgressEvent': Please use the 'new' operator.",
        );
        return;
    }
    let wrapper = args.this();
    let Some(parsed) = webidl::parse_args::<ProgressEventConstructorArgs>(scope, &args) else {
        return;
    };
    let Some(event_type) = moli_v8_util::v8_string_from_utf16_units(scope, &parsed.event_type.0)
    else {
        return;
    };
    if let Some(wrapper) = parsed.init.bind(scope, event_type, Some(wrapper)) {
        rv.set(wrapper.into());
    }
}

fn progress_event_slot_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    receiver: v8::Local<'s, v8::Object>,
    slot: &'static str,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let value =
        event_private_value(scope, receiver, slot).unwrap_or_else(|| v8::undefined(scope).into());
    if value.is_undefined() {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    rv.set(value);
}

pub fn progress_event_length_computable_function_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    progress_event_slot_getter(
        scope,
        instance.target(),
        PROGRESS_EVENT_LENGTH_COMPUTABLE_SLOT,
        rv,
    );
}

pub fn progress_event_loaded_function_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    progress_event_slot_getter(scope, instance.target(), PROGRESS_EVENT_LOADED_SLOT, rv);
}

pub fn progress_event_total_function_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue<'_, v8::Value>,
) {
    progress_event_slot_getter(scope, instance.target(), PROGRESS_EVENT_TOTAL_SLOT, rv);
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::ProgressEvent, signature)]
struct ProgressEventPrototypeDeclaration {
    #[webapi(
        accessor_property = "lengthComputable",
        resolved_getter = progress_event_length_computable_function_getter,
        enumerable
    )]
    _length_computable: (),
    #[webapi(accessor_property, resolved_getter = progress_event_loaded_function_getter, enumerable)]
    loaded: (),
    #[webapi(accessor_property, resolved_getter = progress_event_total_function_getter, enumerable)]
    total: (),
}

pub fn install_progress_event_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name == "ProgressEvent" {
        ProgressEventPrototypeDeclaration::initialize_prototype_template(
            scope,
            template.prototype_template(scope),
        );
    }
}

// This fallback exposes own data properties, including in Service Workers
// without ProgressEvent. It has no private slots for the prototype getters.
#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::ProgressEvent, prototype = "Object",
    scope_lifetime = 'scope,
    data_properties,
    enumerable
)]
struct FileReaderEventFallbackDeclaration<'scope, 'event> {
    r#type: &'event str,
    target: v8::Local<'scope, v8::Object>,
    bubbles: bool,
    cancelable: bool,
    loaded: f64,
    total: f64,
    length_computable: bool,
}

pub fn file_reader_event_fallback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    event_type: &str,
    loaded: f64,
    total: Option<f64>,
) -> Option<v8::Local<'s, v8::Object>> {
    FileReaderEventFallbackDeclaration {
        r#type: event_type,
        target: reader,
        bubbles: false,
        cancelable: false,
        loaded,
        total: total.unwrap_or_default(),
        length_computable: total.is_some(),
    }
    .bind(scope)
    .ok()
}
