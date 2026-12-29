use super::*;
use crate::util::{get_private_value, set_private_value};
use crate::web_api_interfaces;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

const FILE_READER_READY_STATE_SLOT: &str = "__lmFileReaderReadyState";
const FILE_READER_RESULT_SLOT: &str = "__lmFileReaderResult";
const FILE_READER_ERROR_SLOT: &str = "__lmFileReaderError";
const FILE_READER_PROGRESS_WAITING_SLOT: &str = "__lmFileReaderProgressWaiting";

#[derive(Default, WebApiObject)]
#[webapi(interface = web_api_interfaces::FileReader)]
struct FileReaderObjectDeclaration {
    #[webapi(slot = SIMPLE_EVENT_TARGET_LISTENERS_SLOT, init = "null_object")]
    event_listeners: (),

    #[webapi(slot = FILE_READER_READY_STATE_SLOT, init = 0)]
    ready_state: (),

    #[webapi(slot = FILE_READER_RESULT_SLOT, init = "null")]
    result: (),

    #[webapi(slot = FILE_READER_ERROR_SLOT, init = "null")]
    error: (),

    #[webapi(slot = FILE_READER_PENDING_RESULT_SLOT, init = "null")]
    pending_result: (),

    #[webapi(slot = FILE_READER_PENDING_TOTAL_SLOT, init = 0)]
    pending_total: (),

    #[webapi(slot = FILE_READER_READ_ID_SLOT, init = 0)]
    read_id: (),

    #[webapi(slot = FILE_READER_PROGRESS_WAITING_SLOT, init = false)]
    progress_waiting: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::FileReader, signature)]
struct FileReaderPrototypeAccessorsDeclaration {
    #[webapi(
        accessor_property = "onloadstart",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onloadstart"),
        setter_data = v8str(scope, "onloadstart"),
        enumerable
    )]
    onloadstart: (),
    #[webapi(
        accessor_property = "onprogress",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onprogress"),
        setter_data = v8str(scope, "onprogress"),
        enumerable
    )]
    onprogress: (),
    #[webapi(
        accessor_property = "onload",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onload"),
        setter_data = v8str(scope, "onload"),
        enumerable
    )]
    onload: (),
    #[webapi(
        accessor_property = "onloadend",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onloadend"),
        setter_data = v8str(scope, "onloadend"),
        enumerable
    )]
    onloadend: (),
    #[webapi(
        accessor_property = "onerror",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onerror"),
        setter_data = v8str(scope, "onerror"),
        enumerable
    )]
    onerror: (),
    #[webapi(
        accessor_property = "onabort",
        getter = simple_event_target_handler_getter_callback,
        setter = simple_event_target_handler_setter_callback,
        data = v8str(scope, "onabort"),
        setter_data = v8str(scope, "onabort"),
        enumerable
    )]
    onabort: (),

    #[webapi(
        accessor_property,
        resolved_getter = file_reader_ready_state_getter_callback,
        enumerable
    )]
    ready_state: (),

    #[webapi(accessor_property, resolved_getter = file_reader_result_getter_callback, enumerable)]
    result: (),

    #[webapi(accessor_property, resolved_getter = file_reader_error_getter_callback, enumerable)]
    error: (),
}

pub(in crate::context_bootstrap::file_api) fn install_file_reader_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name != "FileReader" {
        return;
    }
    FileReaderPrototypeAccessorsDeclaration::initialize_prototype_template(
        scope,
        template.prototype_template(scope),
    );
}

fn file_reader_ready_state_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let ready_state = file_reader_ready_state(scope, instance.target());
    rv.set(v8::Number::new(scope, ready_state).into());
}

fn file_reader_result_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let result = instance.target();
    let result = file_reader_slot_value(scope, result, FILE_READER_RESULT_SLOT)
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(result);
}

fn file_reader_error_getter_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let error = instance.target();
    let error = file_reader_slot_value(scope, error, FILE_READER_ERROR_SLOT)
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(error);
}

pub(in crate::context_bootstrap::file_api::file_reader) fn initialize_file_reader_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
) {
    FileReaderObjectDeclaration::default()
        .initialize(scope, reader)
        .expect("FileReader declaration should initialize");
    crate::context_bootstrap::shared_event_targets::bind_dispatch_target(scope, reader, reader);
}

pub(in crate::context_bootstrap::file_api::file_reader) fn file_reader_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
) -> f64 {
    file_reader_slot_number(scope, reader, FILE_READER_READY_STATE_SLOT).unwrap_or(0.0)
}

pub(in crate::context_bootstrap::file_api::file_reader) fn set_file_reader_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    ready_state: f64,
) {
    set_file_reader_number_slot(scope, reader, FILE_READER_READY_STATE_SLOT, ready_state);
}

pub(in crate::context_bootstrap::file_api::file_reader) fn set_file_reader_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    result: v8::Local<'s, v8::Value>,
) {
    set_file_reader_slot_value(scope, reader, FILE_READER_RESULT_SLOT, result);
}

pub(in crate::context_bootstrap::file_api::file_reader) fn set_file_reader_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    error: v8::Local<'s, v8::Value>,
) {
    set_file_reader_slot_value(scope, reader, FILE_READER_ERROR_SLOT, error);
}

pub(in crate::context_bootstrap::file_api::file_reader) fn file_reader_read_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
) -> f64 {
    file_reader_slot_number(scope, reader, FILE_READER_READ_ID_SLOT).unwrap_or(0.0)
}

pub(in crate::context_bootstrap::file_api::file_reader) fn set_file_reader_read_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    read_id: f64,
) {
    set_file_reader_number_slot(scope, reader, FILE_READER_READ_ID_SLOT, read_id);
}

pub(in crate::context_bootstrap::file_api::file_reader) fn file_reader_pending_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    file_reader_slot_value(scope, reader, FILE_READER_PENDING_RESULT_SLOT)
}

pub(in crate::context_bootstrap::file_api::file_reader) fn set_file_reader_pending_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    result: v8::Local<'s, v8::Value>,
) {
    set_file_reader_slot_value(scope, reader, FILE_READER_PENDING_RESULT_SLOT, result);
}

pub(in crate::context_bootstrap::file_api::file_reader) fn file_reader_pending_total<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
) -> f64 {
    file_reader_slot_number(scope, reader, FILE_READER_PENDING_TOTAL_SLOT).unwrap_or(0.0)
}

pub(in crate::context_bootstrap::file_api::file_reader) fn set_file_reader_pending_total<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    total: f64,
) {
    set_file_reader_number_slot(scope, reader, FILE_READER_PENDING_TOTAL_SLOT, total);
}

fn file_reader_slot_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<v8::Local<'s, v8::Value>> {
    let reader = moli_webapi_declare::web_api_object_target(scope, reader)?;
    get_private_value(scope, reader, slot)
}

fn file_reader_slot_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    slot: &'static str,
) -> Option<f64> {
    file_reader_slot_value(scope, reader, slot).and_then(|value| value.number_value(scope))
}

fn set_file_reader_slot_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    slot: &'static str,
    value: v8::Local<'s, v8::Value>,
) {
    let reader = moli_webapi_declare::web_api_object_target(scope, reader)
        .expect("FileReader state has a native receiver");
    set_private_value(scope, reader, slot, value);
}

fn set_file_reader_number_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    slot: &'static str,
    value: f64,
) {
    let value = v8::Number::new(scope, value);
    set_file_reader_slot_value(scope, reader, slot, value.into());
}

pub(in crate::context_bootstrap::file_api::file_reader) fn file_reader_progress_waiting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
) -> bool {
    file_reader_slot_value(scope, reader, FILE_READER_PROGRESS_WAITING_SLOT)
        .is_some_and(|value| value.is_true())
}

pub(in crate::context_bootstrap::file_api::file_reader) fn set_file_reader_progress_waiting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<'s, v8::Object>,
    waiting: bool,
) {
    set_file_reader_slot_value(
        scope,
        reader,
        FILE_READER_PROGRESS_WAITING_SLOT,
        v8::Boolean::new(scope, waiting).into(),
    );
}
