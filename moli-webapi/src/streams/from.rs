use super::*;
use moli_v8_util::{get_private_value, throw_type_error, v8str};
use moli_webapi_declare::WebApiObject;
use moli_webidl as webidl;

mod sync;

const READABLE_STREAM_FROM_ITERATOR_SLOT: &str = "__moliReadableStreamFromIterator";
const READABLE_STREAM_FROM_NEXT_METHOD_SLOT: &str = "__moliReadableStreamFromNextMethod";
const READABLE_STREAM_FROM_SYNC_ITERATOR_SLOT: &str = "__moliReadableStreamFromSyncIterator";
const READABLE_STREAM_FROM_REACTION_STREAM_SLOT: &str = "__moliReadableStreamFromReactionStream";

#[derive(WebApiObject)]
#[webapi(plain)]
struct ReadableStreamFromSourceDeclaration<'scope> {
    #[webapi(slot = READABLE_STREAM_FROM_ITERATOR_SLOT)]
    iterator: v8::Local<'scope, v8::Object>,
    #[webapi(slot = READABLE_STREAM_FROM_NEXT_METHOD_SLOT)]
    next_method: v8::Local<'scope, v8::Value>,
    #[webapi(slot = READABLE_STREAM_FROM_SYNC_ITERATOR_SLOT)]
    sync_iterator: bool,
    #[webapi(method, callback = readable_stream_from_pull_callback)]
    pull: (),
    #[webapi(method, callback = readable_stream_from_cancel_callback)]
    cancel: (),
}

#[derive(WebApiObject)]
#[webapi(plain)]
struct ReadableStreamFromReactionDeclaration<'scope> {
    #[webapi(slot = READABLE_STREAM_FROM_REACTION_STREAM_SLOT)]
    stream: v8::Local<'scope, v8::Object>,
}

struct OpenedAsyncSequence<'s> {
    iterator: v8::Local<'s, v8::Object>,
    next_method: v8::Local<'s, v8::Value>,
    sync_iterator: bool,
}

#[derive(webidl::WebIdlArgs)]
#[webidl(prefix = "ReadableStream.from")]
struct ReadableStreamFromArgs<'s> {
    #[webidl(required)]
    iterable: v8::Local<'s, v8::Object>,
}

pub(super) fn readable_stream_from_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(ReadableStreamFromArgs { iterable }) = webidl::parse_args(scope, &args) else {
        return;
    };
    let Ok(sequence) = open_async_sequence(scope, iterable) else {
        return;
    };
    let Ok(source) = adapter::require_internal_stream_value(
        scope,
        "source creation",
        "ReadableStream.from",
        |scope| {
            ReadableStreamFromSourceDeclaration::new(
                sequence.iterator,
                sequence.next_method,
                sequence.sync_iterator,
            )
            .bind(scope)
            .ok()
        },
    ) else {
        return;
    };
    // This is an internal source, so author Object.prototype members cannot
    // provide an inherited start algorithm during native stream setup.
    let null = v8::null(scope);
    if source.set_prototype(scope, null.into()) != Some(true) {
        return;
    }
    let stream = new_readable_stream_object(scope, Some(source), 0.0, None);
    rv.set(stream.into());
}

fn open_async_sequence<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> js::PendingResult<OpenedAsyncSequence<'s>> {
    let async_iterator_symbol = v8::Symbol::get_async_iterator(scope);
    let async_iterator_method = js::pending::get(scope, object, async_iterator_symbol.into())?;
    let (iterator_method, sync_iterator) = if async_iterator_method.is_null_or_undefined() {
        let iterator_symbol = v8::Symbol::get_iterator(scope);
        let iterator_method = js::pending::get(scope, object, iterator_symbol.into())?;
        if iterator_method.is_null_or_undefined() {
            throw_type_error(scope, "ReadableStream.from requires an iterable");
            return Err(JsFailure::Exception(()));
        }
        (iterator_method, true)
    } else {
        (async_iterator_method, false)
    };
    let Ok(iterator_method) = v8::Local::<v8::Function>::try_from(iterator_method) else {
        throw_type_error(
            scope,
            "ReadableStream.from iterator method must be callable",
        );
        return Err(JsFailure::Exception(()));
    };
    let iterator = call_sequence_method(scope, iterator_method.into(), object.into(), &[])?;
    let Ok(iterator) = v8::Local::<v8::Object>::try_from(iterator) else {
        throw_type_error(
            scope,
            "ReadableStream.from iterator method must return an object",
        );
        return Err(JsFailure::Exception(()));
    };
    let next_method = js::pending::get(scope, iterator, v8str(scope, "next").into())?;
    Ok(OpenedAsyncSequence {
        iterator,
        next_method,
        sync_iterator,
    })
}

fn readable_stream_from_pull_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = args.this();
    let Some(iterator) = get_private_value(scope, source, READABLE_STREAM_FROM_ITERATOR_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        throw_type_error(scope, "ReadableStream.from source has no iterator");
        return;
    };
    let Some(next_method) = get_private_value(scope, source, READABLE_STREAM_FROM_NEXT_METHOD_SLOT)
    else {
        throw_type_error(scope, "ReadableStream.from source has no next method");
        return;
    };
    let Ok(controller) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(scope, "ReadableStream.from pull has no controller");
        return;
    };
    let Some(stream) = stream_slot_object(scope, controller, STREAM_CONTROLLER_STREAM_SLOT) else {
        throw_type_error(scope, "ReadableStream.from pull has an invalid controller");
        return;
    };
    let Ok(next_result) = call_sequence_method(scope, next_method, iterator.into(), &[]) else {
        return;
    };
    let sync_iterator = get_private_value(scope, source, READABLE_STREAM_FROM_SYNC_ITERATOR_SLOT)
        .is_some_and(|value| value.boolean_value(scope));
    let next_promise = if sync_iterator {
        sync::adapt_result(scope, iterator, next_result, true)
    } else {
        promise_resolved_with(scope, next_result)
    };
    let Ok(next_promise) = next_promise else {
        return;
    };
    let Ok(reaction) = adapter::require_internal_stream_value(
        scope,
        "reaction creation",
        "ReadableStream.from",
        |scope| {
            ReadableStreamFromReactionDeclaration::new(stream)
                .bind(scope)
                .ok()
        },
    ) else {
        return;
    };
    let Ok(on_fulfilled) = adapter::build_required_stream_callback(
        scope,
        v8::Function::builder(readable_stream_from_next_fulfilled_callback).data(reaction.into()),
        "ReadableStream.from next",
    ) else {
        return;
    };
    if let Ok(promise) = js::pending::then(scope, next_promise, on_fulfilled) {
        rv.set(promise.into());
    }
}

fn readable_stream_from_next_fulfilled_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let Some(stream) = readable_stream_from_reaction(scope, args.data()) else {
        rv.set_undefined();
        return;
    };
    let Ok(result) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "ReadableStream.from iterator next result must be an object",
        );
        return;
    };
    let Ok(done) = js::pending::get(scope, result, v8str(scope, "done").into()) else {
        return;
    };
    if done.boolean_value(scope) {
        let _ = close_stream(scope, stream);
        rv.set_undefined();
        return;
    }
    let Ok(value) = js::pending::get(scope, result, v8str(scope, "value").into()) else {
        return;
    };
    enqueue_readable_stream_from_value(scope, stream, value);
    rv.set_undefined();
}

fn enqueue_readable_stream_from_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    value: v8::Local<'s, v8::Value>,
) {
    if let Err(JsFailure::Exception(EnqueueChunkError::Strategy(error))) =
        enqueue_chunk(scope, stream, value)
    {
        scope.throw_exception(error);
    }
}

fn readable_stream_from_cancel_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let source = args.this();
    let Some(iterator) = get_private_value(scope, source, READABLE_STREAM_FROM_ITERATOR_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())
    else {
        rv.set_undefined();
        return;
    };
    let reason = if args.length() > 0 {
        args.get(0)
    } else {
        v8::undefined(scope).into()
    };
    let Ok(return_method) = sequence_return_method(scope, iterator) else {
        return;
    };
    let sync_iterator = get_private_value(scope, source, READABLE_STREAM_FROM_SYNC_ITERATOR_SLOT)
        .is_some_and(|value| value.boolean_value(scope));
    let return_promise = if let Some(return_method) = return_method {
        let Ok(result) =
            call_sequence_method(scope, return_method.into(), iterator.into(), &[reason])
        else {
            return;
        };
        if sync_iterator {
            sync::adapt_result(scope, iterator, result, false)
        } else {
            promise_resolved_with(scope, result)
        }
    } else if sync_iterator {
        let result = sync::iterator_result(scope, reason, true);
        promise_resolved_with(scope, result.into())
    } else {
        rv.set_undefined();
        return;
    };
    let Ok(return_promise) = return_promise else {
        return;
    };
    let Ok(on_fulfilled) = adapter::build_required_stream_callback(
        scope,
        v8::Function::builder(readable_stream_from_return_fulfilled_callback),
        "ReadableStream.from return",
    ) else {
        return;
    };
    if let Ok(promise) = js::pending::then(scope, return_promise, on_fulfilled) {
        rv.set(promise.into());
    }
}

fn readable_stream_from_return_fulfilled_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let result = args.get(0);
    if !result.is_object() {
        throw_type_error(
            scope,
            "ReadableStream.from iterator return result must be an object",
        );
        return;
    }
    rv.set_undefined();
}

fn readable_stream_from_reaction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let reaction = v8::Local::<v8::Object>::try_from(value).ok()?;
    let stream = get_private_value(scope, reaction, READABLE_STREAM_FROM_REACTION_STREAM_SLOT)
        .and_then(|value| v8::Local::<v8::Object>::try_from(value).ok())?;
    Some(stream)
}

fn sequence_return_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iterator: v8::Local<'s, v8::Object>,
) -> js::PendingResult<Option<v8::Local<'s, v8::Function>>> {
    let method = js::pending::get(scope, iterator, v8str(scope, "return").into())?;
    if method.is_null_or_undefined() {
        return Ok(None);
    }
    if let Ok(method) = v8::Local::<v8::Function>::try_from(method) {
        Ok(Some(method))
    } else {
        throw_type_error(
            scope,
            "ReadableStream.from iterator return method must be callable",
        );
        Err(JsFailure::Exception(()))
    }
}

fn promise_resolved_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    value: v8::Local<'s, v8::Value>,
) -> js::PendingResult<v8::Local<'s, v8::Promise>> {
    if let Ok(promise) = v8::Local::<v8::Promise>::try_from(value) {
        return Ok(promise);
    }
    let resolver = v8::PromiseResolver::new(scope).ok_or(JsFailure::Exception(()))?;
    js::pending::resolve(scope, resolver, value)?;
    Ok(resolver.get_promise(scope))
}

fn call_sequence_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: v8::Local<'s, v8::Value>,
    receiver: v8::Local<'s, v8::Value>,
    arguments: &[v8::Local<'s, v8::Value>],
) -> js::PendingResult<v8::Local<'s, v8::Value>> {
    let Ok(method) = v8::Local::<v8::Function>::try_from(method) else {
        throw_type_error(
            scope,
            "ReadableStream.from iterator next method must be callable",
        );
        return Err(JsFailure::Exception(()));
    };
    js::pending::call(scope, method, receiver, arguments)
}
