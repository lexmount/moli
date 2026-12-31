use super::*;
use crate::interfaces as web_api_interfaces;
use crate::url_search_params::storage::url_search_params_pairs;
use crate::webidl_iterator::{
    MaplikeWebIdlIteratorMethod as IteratorMethod, new_pair_iterator, pair_iterator_result,
    pair_iterator_state, set_iterator_index,
};
use moli_url::search_params::{
    SearchParamsIteratorKind, SearchParamsIteratorValue, search_params_iterator_step,
};
use moli_webapi_declare::WebApiFunctionTemplate;

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::URLSearchParamsIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::IteratorPrototype,
    prototype_to_string_tag = "URLSearchParams Iterator",
    readonly_prototype,
    enumerable
)]
struct UrlSearchParamsIteratorPrototypeDeclaration {
    #[webapi(
        method = "next",
        resolved_callback = url_search_params_iterator_next_callback
    )]
    next: (),
}

pub(super) fn live_url_search_params_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    target: v8::Local<'s, v8::Object>,
    kind: IteratorMethod,
) -> Option<v8::Local<'s, v8::Value>> {
    new_pair_iterator::<UrlSearchParamsIteratorPrototypeDeclaration>(scope, target, kind)
}

fn url_search_params_iterator_next_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let iterator = instance.target();
    let Some((target, index, method)) = pair_iterator_state(scope, iterator) else {
        throw_type_error(
            scope,
            "URLSearchParams Iterator.prototype.next called on incompatible receiver.",
        );
        return;
    };
    let pairs = url_search_params_pairs(scope, target);
    let kind = match method {
        IteratorMethod::Keys => SearchParamsIteratorKind::Keys,
        IteratorMethod::Values => SearchParamsIteratorKind::Values,
        IteratorMethod::Entries => SearchParamsIteratorKind::Entries,
    };
    let step = search_params_iterator_step(&pairs, index, kind);
    if step.done {
        let result = pair_iterator_result(scope, v8::undefined(scope).into(), true);
        rv.set(result.into());
        return;
    }

    let value: Option<v8::Local<'_, v8::Value>> = match step.value {
        Some(SearchParamsIteratorValue::String(value)) => v8_string(scope, &value).map(Into::into),
        Some(SearchParamsIteratorValue::Pair((key, value))) => {
            let Some(key) = v8_string(scope, &key) else {
                rv.set_null();
                return;
            };
            let Some(value) = v8_string(scope, &value) else {
                rv.set_null();
                return;
            };
            Some(v8::Array::new_with_elements(scope, &[key.into(), value.into()]).into())
        }
        None => None,
    };
    let Some(value) = value else {
        rv.set_null();
        return;
    };

    set_iterator_index(
        scope,
        iterator,
        u32::try_from(step.next_index).unwrap_or(u32::MAX),
    );
    let result = pair_iterator_result(scope, value, false);
    rv.set(result.into());
}
