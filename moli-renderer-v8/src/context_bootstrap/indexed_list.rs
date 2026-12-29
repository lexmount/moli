//! Web IDL read-only indexed properties shared by live lists.
use moli_webapi_declare::DataPropertyDescriptorDeclaration;

pub(super) trait IndexedList {
    fn length<'s>(scope: &mut v8::PinScope<'s, '_>, list: v8::Local<'s, v8::Object>) -> u32;
    fn item<'s>(
        scope: &mut v8::PinScope<'s, '_>,
        list: v8::Local<'s, v8::Object>,
        index: u32,
    ) -> Option<v8::Local<'s, v8::Value>>;
}

pub(super) fn configure<L: IndexedList>(template: v8::Local<'_, v8::ObjectTemplate>) {
    template.set_indexed_property_handler(
        v8::IndexedPropertyHandlerConfiguration::new()
            .getter(indexed_getter::<L>)
            .setter(indexed_setter)
            .query(indexed_query::<L>)
            .deleter(indexed_deleter::<L>)
            .enumerator(indexed_enumerator::<L>)
            .definer(indexed_definer)
            .descriptor(indexed_descriptor::<L>),
    );
}

pub(super) fn new_object<'s, L: IndexedList>(
    scope: &mut v8::PinScope<'s, '_>,
) -> v8::Local<'s, v8::Object> {
    let template = moli_webapi_declare::web_api_object_template(scope, 1);
    configure::<L>(template);
    template
        .new_instance(scope)
        .expect("indexed list should instantiate")
}

fn indexed_getter<'s, L: IndexedList>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let Some(value) = L::item(scope, args.holder(), index) else {
        return v8::Intercepted::kNo;
    };
    rv.set(value);
    v8::Intercepted::kYes
}

fn indexed_query<'s, L: IndexedList>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Integer>,
) -> v8::Intercepted {
    if index >= L::length(scope, args.holder()) {
        return v8::Intercepted::kNo;
    }
    rv.set_int32(v8::PropertyAttribute::READ_ONLY.as_u32() as i32);
    v8::Intercepted::kYes
}

fn indexed_setter(
    _scope: &mut v8::PinScope<'_, '_>,
    _index: u32,
    _value: v8::Local<'_, v8::Value>,
    _args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    rv.set_bool(false);
    v8::Intercepted::kYes
}

fn indexed_deleter<'s, L: IndexedList>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    if index >= L::length(scope, args.holder()) {
        return v8::Intercepted::kNo;
    }
    rv.set_bool(false);
    v8::Intercepted::kYes
}

fn indexed_definer(
    _scope: &mut v8::PinScope<'_, '_>,
    _index: u32,
    _descriptor: &v8::PropertyDescriptor,
    _args: v8::PropertyCallbackArguments<'_>,
    mut rv: v8::ReturnValue<'_, v8::Boolean>,
) -> v8::Intercepted {
    // Web IDL indexed properties ignore defineProperty attempts while V8
    // reports the operation as successful, matching Chromium's binding.
    rv.set_bool(true);
    v8::Intercepted::kYes
}

fn indexed_enumerator<'s, L: IndexedList>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Array>,
) {
    let keys = (0..L::length(scope, args.holder()))
        .map(|index| v8::Integer::new_from_unsigned(scope, index).into())
        .collect::<Vec<_>>();
    rv.set(v8::Array::new_with_elements(scope, &keys));
}

fn indexed_descriptor<'s, L: IndexedList>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) -> v8::Intercepted {
    let Some(value) = L::item(scope, args.holder(), index) else {
        return v8::Intercepted::kNo;
    };
    let Ok(descriptor) = DataPropertyDescriptorDeclaration::new(value, false, true).bind(scope)
    else {
        return v8::Intercepted::kNo;
    };
    rv.set(descriptor.into());
    v8::Intercepted::kYes
}
