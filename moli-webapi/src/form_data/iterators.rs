use super::storage::form_data_entries;
use super::*;
use crate::interfaces as web_api_interfaces;
use crate::webidl_iterator::{
    MaplikeWebIdlIteratorMethod as IteratorMethod, new_pair_iterator, pair_iterator_result,
    pair_iterator_state, set_iterator_index,
};
use moli_webapi_declare::WebApiFunctionTemplate;

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::FormDataIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::IteratorPrototype,
    prototype_to_string_tag = "FormData Iterator",
    readonly_prototype,
    enumerable
)]
struct FormDataIteratorPrototypeDeclaration {
    #[webapi(method = "next", resolved_callback = form_data_iterator_next_callback)]
    next: (),
}

pub(super) fn live_form_data_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    kind: IteratorMethod,
) -> Option<v8::Local<'s, v8::Value>> {
    new_pair_iterator::<FormDataIteratorPrototypeDeclaration>(scope, target, kind)
}

fn form_data_iterator_next_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let iterator = instance.target();
    let Some((target, index, method)) = pair_iterator_state(scope, iterator) else {
        rv.set_null();
        return;
    };
    let entries = form_data_entries(scope, target);
    if index >= entries.len() {
        let result = pair_iterator_result(scope, v8::undefined(scope).into(), true);
        rv.set(result.into());
        return;
    }

    let (key, entry_value) = &entries[index];
    let value: Option<v8::Local<'_, v8::Value>> = match method {
        IteratorMethod::Keys => v8_string(scope, key).map(Into::into),
        IteratorMethod::Values => Some(v8::Local::new(scope, entry_value)),
        IteratorMethod::Entries => {
            let Some(key) = v8_string(scope, key) else {
                rv.set_null();
                return;
            };
            let value = v8::Local::new(scope, entry_value);
            Some(v8::Array::new_with_elements(scope, &[key.into(), value]).into())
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
