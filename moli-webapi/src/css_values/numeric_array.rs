use super::*;
use crate::readonly_indexed_list::{
    READONLY_LIST_VALUES_SLOT, readonly_index_handler, readonly_list_values,
};

#[derive(WebApiObject)]
#[webapi(interface = web_api_interfaces::CSSNumericArray)]
struct NumericArrayDeclaration<'s> {
    #[webapi(slot = READONLY_LIST_VALUES_SLOT)]
    values: v8::Local<'s, v8::Array>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(interface = web_api_interfaces::CSSNumericArray, enumerable)]
struct NumericArrayPrototype {
    #[webapi(accessor_property, getter = length_getter)]
    length: (),
    #[webapi(intrinsic_data_property = v8::Intrinsic::ArrayProtoEntries)]
    entries: (),
    #[webapi(intrinsic_data_property = v8::Intrinsic::ArrayProtoKeys)]
    keys: (),
    #[webapi(intrinsic_data_property = v8::Intrinsic::ArrayProtoValues)]
    values: (),
    #[webapi(intrinsic_data_property = v8::Intrinsic::ArrayProtoForEach)]
    for_each: (),
    #[webapi(intrinsic_data_property = v8::Intrinsic::ArrayProtoValues, symbol = "iterator")]
    iterator: (),
}

pub(super) fn install<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    template: v8::Local<'s, v8::FunctionTemplate>,
) {
    NumericArrayPrototype::initialize_prototype_template(scope, template.prototype_template(scope));
    install_indexed(template.instance_template(scope));
}

fn install_indexed(template: v8::Local<'_, v8::ObjectTemplate>) {
    template.set_indexed_property_handler(readonly_index_handler().query(query).definer(definer));
}

pub fn new<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    values: v8::Local<'s, v8::Array>,
) -> v8::Local<'s, v8::Object> {
    use moli_v8_util::{WebApiIntrinsicKind, WebApiIntrinsicLookup, lookup_web_api_intrinsic};

    let array = NumericArrayDeclaration::new(values);
    let name = web_api_interfaces::CSSNumericArray::DESCRIPTOR.name();
    match lookup_web_api_intrinsic(scope, name, WebApiIntrinsicKind::Instance) {
        // The realm template already has the indexed property handler.
        WebApiIntrinsicLookup::Managed(instance) => {
            let object = instance.expect("CSSNumericArray instance");
            array
                .initialize(scope, object)
                .expect("CSSNumericArray slots");
            object
        }
        WebApiIntrinsicLookup::Unmanaged => {
            // Standalone hosts have no instance template to resolve.
            let template = moli_webapi_declare::web_api_object_template(scope, 1);
            install_indexed(template);
            let object = template
                .new_instance(scope)
                .expect("CSSNumericArray instance");
            array
                .bind_into(scope, object)
                .expect("CSSNumericArray should bind");
            object
        }
    }
}

fn length_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    if let Some(values) = readonly_list_values(scope, args.this()) {
        rv.set_uint32(values.length());
    }
}

fn query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Integer>,
) -> v8::Intercepted {
    if readonly_list_values(scope, args.holder()).is_none_or(|a| index >= a.length()) {
        return v8::Intercepted::kNo;
    }
    rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
    v8::Intercepted::kYes
}

fn definer(
    _scope: &mut v8::PinScope<'_, '_>,
    _index: u32,
    _descriptor: &v8::PropertyDescriptor,
    _args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    rv.set_bool(false);
    v8::Intercepted::kYes
}
