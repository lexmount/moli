//! Indexed DOMRectList snapshots, independent of the layout producer.

use crate::interfaces as web_api_interfaces;
use crate::readonly_indexed_list::{
    READONLY_LIST_VALUES_SLOT, readonly_index_handler, readonly_list_values,
};
use moli_v8_util::throw_type_error;
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject, WebApiValue};
use moli_webidl as webidl;

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::DOMRectList, enumerable)]
struct DomRectListPrototypeDeclaration {
    #[webapi(accessor_property, resolved_getter = dom_rect_list_length_getter)]
    length: (),

    #[webapi(method, length = 1, resolved_callback = dom_rect_list_item_callback)]
    item: (),

    #[webapi(
        intrinsic_data_property = v8::Intrinsic::ArrayProtoValues,
        symbol = "iterator"
    )]
    iterator: (),
}

#[derive(WebApiObject)]
#[webapi(
    interface = web_api_interfaces::DOMRectList,
    require_prototype,
    fallback_to_string_tag = "DOMRectList"
)]
struct DomRectListObjectDeclaration<'scope> {
    #[webapi(slot = READONLY_LIST_VALUES_SLOT)]
    values: v8::Local<'scope, v8::Array>,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "DOMRectList.item")]
struct DomRectListItemArgs {
    #[webidl(required)]
    index: u32,
}

pub fn build_dom_rect_list_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rects: &[v8::Local<'s, v8::Object>],
) -> v8::Local<'s, v8::Object> {
    let values = rects
        .to_v8_value(scope)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
        .unwrap_or_else(|| v8::Array::new(scope, 0));
    let template = moli_webapi_declare::web_api_object_template(scope, 1);
    template.set_indexed_property_handler(
        readonly_index_handler()
            .query(dom_rect_list_indexed_query)
            .definer(dom_rect_list_indexed_definer),
    );
    let object = template
        .new_instance(scope)
        .expect("DOMRectList object template should instantiate");
    DomRectListObjectDeclaration::new(values)
        .bind_into(scope, object)
        .expect("DOMRectList declaration should bind");
    object
}

pub fn install_dom_rect_list_template_bindings<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
    interface_name: &str,
) {
    if interface_name == "DOMRectList" {
        DomRectListPrototypeDeclaration::initialize_prototype_template(
            scope,
            template.prototype_template(scope),
        );
    }
}

fn require_readonly_list_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    member: &str,
) -> Option<v8::Local<'s, v8::Array>> {
    readonly_list_values(scope, object).or_else(|| {
        throw_type_error(
            scope,
            &format!("Failed to execute '{member}' on 'DOMRectList': Illegal invocation."),
        );
        None
    })
}

fn dom_rect_list_length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(values) = require_readonly_list_values(scope, instance.target(), "get length") else {
        return;
    };
    rv.set_uint32(values.length());
}

fn dom_rect_list_item_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(values) = require_readonly_list_values(scope, instance.target(), "item") else {
        return;
    };
    let Some(parsed) = webidl::parse_args::<DomRectListItemArgs>(scope, &args) else {
        return;
    };
    if parsed.index >= values.length() {
        rv.set(v8::null(scope).into());
        return;
    }
    match values.get_index(scope, parsed.index) {
        Some(value) if !value.is_null_or_undefined() => rv.set(value),
        _ => rv.set(v8::null(scope).into()),
    }
}

fn dom_rect_list_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Integer>,
) -> v8::Intercepted {
    let Some(values) = readonly_list_values(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    if index >= values.length() {
        return v8::Intercepted::kNo;
    }
    rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
    v8::Intercepted::kYes
}

fn dom_rect_list_indexed_definer(
    _scope: &mut v8::PinScope<'_, '_>,
    _index: u32,
    _descriptor: &v8::PropertyDescriptor,
    _args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    rv.set_bool(true);
    v8::Intercepted::kYes
}
