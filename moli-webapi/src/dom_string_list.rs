use crate::interfaces as web_api_interfaces;
use crate::readonly_indexed_list::{
    READONLY_LIST_VALUES_SLOT, readonly_index_handler, readonly_list_values,
};
use moli_v8_util::throw_type_error;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
use moli_webidl as webidl;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DOMStringList, enumerable, signature)]
struct DomStringListPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = dom_string_list_length_getter)]
    length: (),
    #[webapi(method, length = 1, resolved_callback = dom_string_list_contains_callback)]
    contains: (),
    #[webapi(method, length = 1, resolved_callback = dom_string_list_item_callback)]
    item: (),
    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::DOMStringList, require_prototype)]
struct DomStringListObjectDeclaration<'s> {
    #[webapi(slot = READONLY_LIST_VALUES_SLOT)]
    values: v8::Local<'s, v8::Array>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMStringList.item")]
struct DomStringListItemArgs {
    #[webidl(required)]
    index: u32,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMStringList.contains")]
struct DomStringListContainsArgs {
    #[webidl(required, name = "string", converter = "raw")]
    expected: webidl::DomString16,
}

pub fn new_dom_string_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: v8::Local<'s, v8::Array>,
) -> v8::Local<'s, v8::Object> {
    web_api_interfaces::DOMStringList::DESCRIPTOR
        .bind_indexed(
            scope,
            DomStringListObjectDeclaration::new(values),
            install_indexed,
        )
        .expect("IDB DOMStringList declaration should bind")
}

fn install_indexed(template: v8::Local<'_, v8::ObjectTemplate>) {
    template.set_indexed_property_handler(
        readonly_index_handler().definer(dom_string_list_indexed_definer),
    );
}

pub fn install_dom_string_list_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name == "DOMStringList" {
        DomStringListPrototypeDeclaration::initialize_prototype_template(
            scope,
            template.prototype_template(scope),
        );
        install_indexed(template.instance_template(scope));
    }
}

fn require_dom_string_list_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    member: &str,
) -> Option<v8::Local<'s, v8::Array>> {
    readonly_list_values(scope, object).or_else(|| {
        throw_type_error(
            scope,
            &format!("Failed to execute '{member}' on 'DOMStringList': Illegal invocation."),
        );
        None
    })
}

fn dom_string_list_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(values) = require_dom_string_list_values(scope, instance.target(), "get length")
    else {
        return;
    };
    rv.set_uint32(values.length());
}

fn dom_string_list_contains_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(values) = require_dom_string_list_values(scope, instance.target(), "contains") else {
        return;
    };
    let Some(parsed) = webidl::parse_args::<DomStringListContainsArgs>(scope, &args) else {
        return;
    };
    let Some(expected) =
        v8::String::new_from_two_byte(scope, &parsed.expected.0, v8::NewStringType::Normal)
    else {
        return;
    };
    for index in 0..values.length() {
        let Some(value) = values.get_index(scope, index) else {
            continue;
        };
        if value
            .to_string(scope)
            .is_some_and(|value| value.strict_equals(expected.into()))
        {
            rv.set_bool(true);
            return;
        }
    }
    rv.set_bool(false);
}

fn dom_string_list_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(values) = require_dom_string_list_values(scope, instance.target(), "item") else {
        return;
    };
    let Some(parsed) = webidl::parse_args::<DomStringListItemArgs>(scope, &args) else {
        return;
    };
    match values.get_index(scope, parsed.index) {
        Some(value) if value.is_null_or_undefined() => rv.set(v8::null(scope).into()),
        Some(value) => rv.set(value),
        None => rv.set(v8::null(scope).into()),
    }
}

fn dom_string_list_indexed_definer(
    _scope: &mut v8::PinScope<'_, '_>,
    _index: u32,
    _descriptor: &v8::PropertyDescriptor,
    _args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    rv.set_bool(false);
    v8::Intercepted::kYes
}
