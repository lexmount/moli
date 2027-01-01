//! Native media error values and their legacy constants.
use crate::interfaces as web_api_interfaces;
use moli_v8_util::{
    callback_data_index_value, callback_data_item, get_private_value, throw_type_error, v8_string,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};

const MEDIA_ERROR_CODE_SLOT: &str = "__moliMediaErrorCode";
const MEDIA_ERROR_MESSAGE_SLOT: &str = "__moliMediaErrorMessage";
const MEDIA_ERROR_ATTRIBUTE_SLOTS: &[&str] = &[MEDIA_ERROR_CODE_SLOT, MEDIA_ERROR_MESSAGE_SLOT];

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::MediaError, require_prototype)]
struct MediaErrorObjectDeclaration<'s> {
    #[webapi(slot = MEDIA_ERROR_CODE_SLOT)]
    code: u32,
    #[webapi(slot = MEDIA_ERROR_MESSAGE_SLOT)]
    message: v8::Local<'s, v8::String>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::MediaError, enumerable)]
struct MediaErrorConstantsDeclaration {
    #[webapi(constant = "MEDIA_ERR_ABORTED", value = 1u32)]
    media_err_aborted: (),
    #[webapi(constant = "MEDIA_ERR_NETWORK", value = 2u32)]
    media_err_network: (),
    #[webapi(constant = "MEDIA_ERR_DECODE", value = 3u32)]
    media_err_decode: (),
    #[webapi(constant = "MEDIA_ERR_SRC_NOT_SUPPORTED", value = 4u32)]
    media_err_src_not_supported: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::MediaError, enumerable, signature)]
struct MediaErrorPrototypeDeclaration {
    #[webapi(
        accessor_property,
        resolved_getter = media_error_attribute_getter,
        data = callback_data_index_value(scope, 0),
        enumerable
    )]
    code: (),
    #[webapi(
        accessor_property,
        resolved_getter = media_error_attribute_getter,
        data = callback_data_index_value(scope, 1),
        enumerable
    )]
    message: (),
}

fn media_error_attribute_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'s, v8::Value>,
) {
    let Some(slot) = callback_data_item(
        scope,
        &args,
        MEDIA_ERROR_ATTRIBUTE_SLOTS,
        "MediaError attributes",
    ) else {
        return;
    };
    let Some(value) = get_private_value(scope, instance.target(), slot) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set(value);
}

pub fn new_media_error_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    code: u32,
    message: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    MediaErrorObjectDeclaration::new(code, v8_string(scope, message)?)
        .bind(scope)
        .ok()
}

pub fn media_error_constructor_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    throw_type_error(
        scope,
        "Failed to construct 'MediaError': Illegal constructor.",
    );
}

pub fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    MediaErrorConstantsDeclaration::initialize_template(scope, template);
    let prototype = template.prototype_template(scope);
    MediaErrorConstantsDeclaration::initialize_prototype_template(scope, prototype);
    MediaErrorPrototypeDeclaration::initialize_prototype_template(scope, prototype);
}
