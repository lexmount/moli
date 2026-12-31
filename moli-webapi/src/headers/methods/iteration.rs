use super::super::store::headers_entries;
use super::*;
use crate::callbacks::invoke_synchronous_webidl_callback_function;
use crate::interfaces as web_api_interfaces;
use crate::webidl_iterator::{
    MaplikeWebIdlIteratorMethod as IteratorMethod, new_pair_iterator, pair_iterator_result,
    pair_iterator_state, set_iterator_index,
};
use moli_webapi_declare::WebApiFunctionTemplate;
use moli_webidl as webidl;

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "Headers.forEach")]
struct HeadersForEachArgs<'s> {
    #[webidl(
        required,
        converter = "callback_function",
        missing_message = "Headers.forEach requires a callback"
    )]
    callback: webidl::WebIdlCallbackFunction,
    this_arg: Option<v8::Local<'s, v8::Value>>,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::HeadersIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::IteratorPrototype,
    prototype_to_string_tag = "Headers Iterator",
    readonly_prototype,
    enumerable
)]
struct HeadersIteratorPrototypeDeclaration {
    #[webapi(method, resolved_callback = headers_iterator_next_callback)]
    next: (),
}

pub fn headers_keys_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let this = instance.target();
    if let Some(iter) = live_headers_iterator(scope, this, IteratorMethod::Keys) {
        rv.set(iter);
    } else {
        rv.set_undefined();
    }
}

pub fn headers_values_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let this = instance.target();
    if let Some(iter) = live_headers_iterator(scope, this, IteratorMethod::Values) {
        rv.set(iter);
    } else {
        rv.set_undefined();
    }
}

pub fn headers_entries_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let this = instance.target();
    if let Some(iter) = live_headers_iterator(scope, this, IteratorMethod::Entries) {
        rv.set(iter);
    } else {
        rv.set_undefined();
    }
}

pub fn headers_for_each_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let this = instance.target();
    let Some(parsed) = webidl::parse_args::<HeadersForEachArgs>(scope, &args) else {
        return;
    };
    let this_arg = parsed
        .this_arg
        .unwrap_or_else(|| v8::undefined(scope).into());
    let callback = parsed.callback.prepare(scope);
    let mut index = 0;
    loop {
        // Script can change both the values and the sorted pair order.
        let entries = headers_entries(scope, this);
        let Some((name, value)) = entries.get(index) else {
            break;
        };
        index += 1;
        let Some(name) = v8_string(scope, name) else {
            continue;
        };
        let Some(value) = v8_string(scope, value) else {
            continue;
        };
        if invoke_synchronous_webidl_callback_function(
            scope,
            &callback,
            this_arg,
            &[value.into(), name.into(), args.this().into()],
        )
        .is_err()
        {
            return;
        }
    }
    rv.set_undefined();
}

fn live_headers_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    kind: IteratorMethod,
) -> Option<v8::Local<'s, v8::Value>> {
    new_pair_iterator::<HeadersIteratorPrototypeDeclaration>(scope, target, kind)
}

fn headers_iterator_next_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let iterator = instance.target();
    let Some((target, index, method)) = pair_iterator_state(scope, iterator) else {
        rv.set_null();
        return;
    };
    let entries = headers_entries(scope, target);
    if index >= entries.len() {
        let result = pair_iterator_result(scope, v8::undefined(scope).into(), true);
        rv.set(result.into());
        return;
    }

    let (name, value) = &entries[index];
    let value = match method {
        IteratorMethod::Keys => v8_string(scope, name).map(Into::into),
        IteratorMethod::Values => v8_string(scope, value).map(Into::into),
        IteratorMethod::Entries => {
            let Some(name) = v8_string(scope, name) else {
                rv.set_null();
                return;
            };
            let Some(value) = v8_string(scope, value) else {
                rv.set_null();
                return;
            };
            Some(v8::Array::new_with_elements(scope, &[name.into(), value.into()]).into())
        }
    };
    let Some(value) = value else {
        rv.set_null();
        return;
    };

    set_iterator_index(
        scope,
        iterator,
        u32::try_from(index + 1).unwrap_or(u32::MAX),
    );
    let result = pair_iterator_result(scope, value, false);
    rv.set(result.into());
}
