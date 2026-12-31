//! Live iterators over V8-traced Highlight records. No native range or registry owner is retained.
use crate::interfaces as web_api_interfaces;
use crate::webidl_iterator::new_iterator;
use moli_v8_util::{
    get_private_object, get_private_value, set_private_value, throw_type_error, v8str,
};
use moli_webapi_declare::{WebApiFunctionTemplate, WebApiObject};
const HIGHLIGHT_ITERATOR_RECORDS_SLOT: &str = "__moliHighlightIteratorRecords";
const HIGHLIGHT_ITERATOR_MAPPER_SLOT: &str = "__moliHighlightIteratorMapper";
const HIGHLIGHT_ITERATOR_INDEX_SLOT: &str = "__moliHighlightIteratorIndex";

#[derive(WebApiObject)]
#[webapi(plain)]
struct HighlightIteratorObjectDeclaration<'s> {
    #[webapi(slot = HIGHLIGHT_ITERATOR_RECORDS_SLOT)]
    records: v8::Local<'s, v8::Array>,
    #[webapi(slot = HIGHLIGHT_ITERATOR_MAPPER_SLOT)]
    mapper: v8::Local<'s, v8::Function>,
    #[webapi(slot = HIGHLIGHT_ITERATOR_INDEX_SLOT)]
    index: i32,
}

#[derive(WebApiObject)]
#[webapi(plain, data_properties, enumerable)]
struct HighlightIteratorResultDeclaration<'s> {
    value: v8::Local<'s, v8::Value>,
    done: bool,
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::HighlightIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::SetIteratorPrototype,
    prototype_to_string_tag = "Highlight Iterator",
    readonly_prototype,
    enumerable
)]
struct HighlightIteratorPrototypeDeclaration {
    #[webapi(method, length = 0, resolved_callback = highlight_iterator_next_callback)]
    next: (),
}

#[derive(WebApiFunctionTemplate)]
#[webapi(
    interface = web_api_interfaces::HighlightRegistryIterator,
    signature,
    intrinsic_prototype_parent = v8::Intrinsic::MapIteratorPrototype,
    prototype_to_string_tag = "HighlightRegistry Iterator",
    readonly_prototype,
    enumerable
)]
struct HighlightRegistryIteratorPrototypeDeclaration {
    #[webapi(method, length = 0, resolved_callback = highlight_iterator_next_callback)]
    next: (),
}

#[derive(Clone, Copy)]
enum HighlightIteratorKind {
    Highlight,
    Registry,
}

pub(super) fn highlight_iterator_factory_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let kind = match args.get(0).uint32_value(scope) {
        Some(0) => HighlightIteratorKind::Highlight,
        Some(1) => HighlightIteratorKind::Registry,
        _ => {
            throw_type_error(scope, "Invalid Highlight iterator kind");
            return;
        }
    };
    let Ok(records) = v8::Local::<v8::Array>::try_from(args.get(1)) else {
        throw_type_error(scope, "Invalid Highlight iterator records");
        return;
    };
    let Ok(mapper) = v8::Local::<v8::Function>::try_from(args.get(2)) else {
        throw_type_error(scope, "Invalid Highlight iterator mapper");
        return;
    };
    let iterator = match kind {
        HighlightIteratorKind::Highlight => {
            new_iterator::<HighlightIteratorPrototypeDeclaration>(scope)
        }
        HighlightIteratorKind::Registry => {
            new_iterator::<HighlightRegistryIteratorPrototypeDeclaration>(scope)
        }
    };
    let Some(iterator) = iterator else {
        throw_type_error(scope, "Failed to create Highlight iterator");
        return;
    };
    if HighlightIteratorObjectDeclaration::new(records, mapper, 0)
        .bind_into(scope, iterator)
        .is_err()
    {
        throw_type_error(scope, "Failed to initialize Highlight iterator");
        return;
    }
    rv.set(iterator.into());
}

fn highlight_iterator_next_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    instance: moli_webapi_declare::WebApiInstance<'s>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let iterator = instance.target();
    let Some(records) = get_private_object(scope, iterator, HIGHLIGHT_ITERATOR_RECORDS_SLOT)
        .and_then(|value| v8::Local::<v8::Array>::try_from(value).ok())
    else {
        throw_type_error(
            scope,
            "Highlight iterator next called on an incompatible receiver.",
        );
        return;
    };
    let Some(mapper) = get_private_value(scope, iterator, HIGHLIGHT_ITERATOR_MAPPER_SLOT)
        .and_then(|value| v8::Local::<v8::Function>::try_from(value).ok())
    else {
        throw_type_error(scope, "Highlight iterator mapper is unavailable.");
        return;
    };
    let Some(mut index) = get_private_value(scope, iterator, HIGHLIGHT_ITERATOR_INDEX_SLOT)
        .and_then(|value| value.integer_value(scope))
        .and_then(|value| u32::try_from(value).ok())
    else {
        throw_type_error(scope, "Highlight iterator state is unavailable.");
        return;
    };
    while index < records.length() {
        let record_index = index;
        index = index.saturating_add(1);
        set_private_value(
            scope,
            iterator,
            HIGHLIGHT_ITERATOR_INDEX_SLOT,
            v8::Integer::new_from_unsigned(scope, index).into(),
        );
        let Some(record) = records
            .get_index(scope, record_index)
            .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
        else {
            continue;
        };
        let deleted = record
            .get(scope, v8str(scope, "deleted").into())
            .is_some_and(|value| value.boolean_value(scope));
        if deleted {
            continue;
        }
        // This mapper is captured by the Highlight runtime, not an IDL callback registration.
        // Keep the existing native script-entry microtask policy.
        let Ok(value) = moli_v8_util::with_microtasks_scope(scope, |scope| {
            moli_v8_util::js::pending::call(
                scope,
                mapper,
                v8::undefined(scope).into(),
                &[record.into()],
            )
        }) else {
            return;
        };
        let result = HighlightIteratorResultDeclaration::new(value, false)
            .bind(scope)
            .expect("Highlight iterator result declaration should bind");
        rv.set(result.into());
        return;
    }
    let result = HighlightIteratorResultDeclaration::new(v8::undefined(scope).into(), true)
        .bind(scope)
        .expect("Highlight iterator result declaration should bind");
    rv.set(result.into());
}
