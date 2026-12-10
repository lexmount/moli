//! Fetch's read-all-bytes loop uses internal Streams read requests. Public
//! reader promises would expose intermediate `{ value, done }` objects to
//! thenable assimilation before Fetch has checked or copied the chunk.

use super::*;
use crate::context_bootstrap::{
    begin_readable_stream_body_consumption, cancel_readable_stream, maybe_pull_stream,
    prepare_readable_stream_read_with_steps,
};
use crate::util::set_null_prototype;
use moli_webapi::streams::adapter::suppress_promise_unhandled_rejection;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(crate) type BodyChunkWriteResult<'s> =
    Result<Option<v8::Local<'s, v8::Promise>>, v8::Local<'s, v8::Value>>;
type BodyChunkWriter = dyn for<'s, 'i> Fn(
    &mut v8::PinScope<'s, 'i>,
    v8::Local<'s, v8::Object>,
    Vec<u8>,
) -> BodyChunkWriteResult<'s>;

#[derive(Clone)]
pub(crate) struct BodyChunkSink<'s> {
    pub(crate) write: Rc<BodyChunkWriter>,
    pub(crate) admission: Option<v8::Local<'s, v8::Promise>>,
    pub(crate) collect_body: bool,
}

struct PendingSink {
    write: Rc<BodyChunkWriter>,
    chunk: Option<Vec<u8>>,
}

thread_local! {
    static NEXT_SINK: Cell<u64> = const { Cell::new(1) };
    static SINKS: RefCell<HashMap<u64, PendingSink>> = RefCell::new(HashMap::new());
}

const STREAM: &str = "__moliBodyConsumerStream";
const BODY_OWNER: &str = "__moliBodyConsumerOwner";
const RESOLVER: &str = "__moliBodyConsumerResolver";
const CHUNKS: &str = "__moliBodyConsumerChunks";
const KIND: &str = "__moliBodyConsumerKind";
const SINK: &str = "__moliBodyConsumerSink";
const STEPS: &str = "__moliBodyConsumerSteps";
const DRAINING: &str = "__moliBodyConsumerDraining";
const READ_AGAIN: &str = "__moliBodyConsumerReadAgain";
const FINISHED: &str = "__moliBodyConsumerFinished";
const SUCCEEDED: &str = "__moliBodyConsumerSucceeded";
const REASON: &str = "__moliBodyConsumerReason";
const DESTINATION: &str = "__moliBodyConsumerDestination";

#[derive(WebApiObject)]
#[webapi(plain)]
struct BodyConsumerDeclaration<'scope> {
    #[webapi(slot = BODY_OWNER)]
    body_owner: v8::Local<'scope, v8::Object>,
    #[webapi(slot = STREAM)]
    stream: v8::Local<'scope, v8::Object>,
    #[webapi(slot = RESOLVER)]
    resolver: v8::Local<'scope, v8::Object>,
    #[webapi(slot = CHUNKS)]
    chunks: Option<v8::Local<'scope, v8::Array>>,
    #[webapi(slot = KIND)]
    kind: Option<&'static str>,
    #[webapi(slot = SINK)]
    sink: Option<v8::Local<'scope, v8::BigInt>>,
    #[webapi(slot = DESTINATION)]
    destination: Option<v8::Local<'scope, v8::Object>>,
    #[webapi(slot = STEPS, init = "null")]
    steps: (),
    #[webapi(slot = DRAINING, init = false)]
    draining: (),
    #[webapi(slot = READ_AGAIN, init = false)]
    read_again: (),
    #[webapi(slot = FINISHED, init = false)]
    finished: (),
    #[webapi(slot = SUCCEEDED, init = false)]
    succeeded: (),
    #[webapi(slot = REASON, init = "null")]
    reason: (),
}

#[derive(Clone, Copy)]
struct Consumer<'s>(v8::Local<'s, v8::Object>);

impl<'s> Consumer<'s> {
    fn value(self, scope: &mut v8::PinScope<'s, '_>, slot: &str) -> v8::Local<'s, v8::Value> {
        get_private_value(scope, self.0, slot).unwrap_or_else(|| v8::undefined(scope).into())
    }

    fn sink_id(self, scope: &mut v8::PinScope<'s, '_>) -> Option<u64> {
        let id = v8::Local::<v8::BigInt>::try_from(self.value(scope, SINK)).ok()?;
        let (id, lossless) = id.u64_value();
        lossless.then_some(id)
    }

    fn stream(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
        v8::Local::try_from(self.value(scope, STREAM))
            .expect("body consumer must retain its stream")
    }

    fn read_after(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        acknowledgement: v8::Local<'s, v8::Promise>,
    ) {
        let resume = v8::Function::builder(forwarded_chunk_step)
            .data(self.0.into())
            .build(scope)
            .expect("body sink acknowledgement callback");
        let reject = v8::Function::builder(error_callback_step)
            .data(self.0.into())
            .build(scope)
            .expect("body sink error callback");
        if acknowledgement.then2(scope, resume, reject).is_none() {
            let error = v8::Exception::type_error(
                scope,
                v8str(scope, "Could not await the response body consumer"),
            );
            self.finish(scope, Some(error));
        }
    }

    fn flag(self, scope: &mut v8::PinScope<'s, '_>, slot: &str) -> bool {
        self.value(scope, slot).is_true()
    }

    fn set_flag(self, scope: &mut v8::PinScope<'s, '_>, slot: &str, value: bool) {
        set_private_value(scope, self.0, slot, v8::Boolean::new(scope, value).into());
    }

    fn array(self, scope: &mut v8::PinScope<'s, '_>, slot: &str) -> v8::Local<'s, v8::Array> {
        v8::Local::try_from(self.value(scope, slot)).expect("body consumer array must exist")
    }

    fn read(self, scope: &mut v8::PinScope<'s, '_>) {
        if self.flag(scope, FINISHED) {
            return;
        }
        if self.flag(scope, DRAINING) {
            self.set_flag(scope, READ_AGAIN, true);
            return;
        }
        self.set_flag(scope, DRAINING, true);
        let stream = self.stream(scope);
        let steps = self.array(scope, STEPS);
        let callbacks = [0, 1, 2].map(|index| {
            v8::Local::try_from(steps.get_index(scope, index).expect("read step must exist"))
                .expect("read step must be a function")
        });
        let mut pull = false;
        loop {
            self.set_flag(scope, READ_AGAIN, false);
            pull |= prepare_readable_stream_read_with_steps(
                scope,
                stream,
                callbacks[0],
                callbacks[1],
                callbacks[2],
            );
            if self.flag(scope, FINISHED) || !self.flag(scope, READ_AGAIN) {
                break;
            }
        }
        self.set_flag(scope, DRAINING, false);
        // Drain already queued chunks before calling author pull code. This
        // implements recursive chunk steps without growing the native stack.
        if pull {
            maybe_pull_stream(scope, stream);
        }
    }

    fn finish(self, scope: &mut v8::PinScope<'s, '_>, error: Option<v8::Local<'s, v8::Value>>) {
        if self.flag(scope, FINISHED) {
            return;
        }
        self.set_flag(scope, FINISHED, true);
        self.set_flag(scope, SUCCEEDED, error.is_none());
        if let Some(error) = error {
            set_private_value(scope, self.0, REASON, error);
            set_private_value(scope, self.0, CHUNKS, v8::null(scope).into());
        }
        if let Ok(destination) = v8::Local::<v8::Object>::try_from(self.value(scope, DESTINATION)) {
            let destination = BodyTaskDestination::from_value(scope, destination);
            let context = destination.context(scope);
            let scope = &mut v8::ContextScope::new(scope, context);
            let callback = v8::Function::builder(materialize_callback)
                .data(self.0.into())
                .build(scope)
                .expect("body materialization callback must allocate");
            destination.queue(scope, callback);
        } else {
            let callback = v8::Function::builder(materialize_callback)
                .data(self.0.into())
                .build(scope)
                .expect("body materialization callback must allocate");
            // Internal consumers retain their existing completion boundary;
            // only public Body consumption targets the receiver's global.
            scope.enqueue_microtask(callback);
        }
    }
}

pub(super) fn consume_readable_body_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    stream: v8::Local<'s, v8::Object>,
    kind: NetworkBodyConsumptionKind,
    sink: Option<BodyChunkSink<'s>>,
    task_destination: Option<BodyTaskDestination>,
) -> (NetworkBodyConsumption<'s>, Option<v8::Global<v8::Object>>) {
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return (NetworkBodyConsumption::Failed, None);
    };
    if !begin_readable_stream_body_consumption(scope, stream) {
        let error = v8::Exception::type_error(scope, v8str(scope, "Body stream is locked"));
        return (NetworkBodyConsumption::Rejected(error), None);
    }
    let promise = resolver.get_promise(scope);
    let kind = sink
        .as_ref()
        .is_none_or(|sink| sink.collect_body)
        .then_some(match kind {
            NetworkBodyConsumptionKind::Text => "text",
            NetworkBodyConsumptionKind::Json => "json",
            NetworkBodyConsumptionKind::ArrayBuffer => "arrayBuffer",
            NetworkBodyConsumptionKind::Bytes => "bytes",
            NetworkBodyConsumptionKind::Blob => "blob",
            NetworkBodyConsumptionKind::FormData => "formData",
        });
    let chunks = kind.map(|_| {
        let chunks = v8::Array::new(scope, 0);
        set_null_prototype(scope, chunks.into());
        chunks
    });
    let sink_id = sink.as_ref().map(|_| {
        NEXT_SINK.with(|next| {
            let id = next.get();
            next.set(id.checked_add(1).expect("body sink IDs exhausted"));
            id
        })
    });
    let sink_slot = sink_id.map(|id| v8::BigInt::new_from_u64(scope, id));
    let destination = task_destination.map(|destination| destination.to_value(scope));
    let consumer = Consumer(
        BodyConsumerDeclaration::new(
            object,
            stream,
            resolver.into(),
            chunks,
            kind,
            sink_slot,
            destination,
        )
        .bind(scope)
        .expect("body consumer declaration must bind"),
    );
    let admission = if let Some((id, sink)) = sink_id.zip(sink) {
        SINKS.with_borrow_mut(|sinks| {
            sinks.insert(
                id,
                PendingSink {
                    write: sink.write,
                    chunk: None,
                },
            )
        });
        crate::v8_finalizer::track_context_owned_v8_finalizer(scope, consumer.0, move || {
            SINKS.with_borrow_mut(|sinks| sinks.remove(&id));
        });
        sink.admission
    } else {
        None
    };
    let callbacks = [
        v8::Function::builder(chunk_callback_step)
            .data(consumer.0.into())
            .build(scope),
        v8::Function::builder(close_callback_step)
            .data(consumer.0.into())
            .build(scope),
        v8::Function::builder(error_callback_step)
            .data(consumer.0.into())
            .build(scope),
    ]
    .map(|step| step.expect("body read step must allocate").into());
    let steps = v8::Array::new_with_elements(scope, &callbacks);
    set_null_prototype(scope, steps.into());
    set_private_value(scope, consumer.0, STEPS, steps.into());
    let cancel_handle = sink_id.map(|_| v8::Global::new(scope, stream));
    if let Some(admission) = admission {
        consumer.read_after(scope, admission);
    } else {
        consumer.read(scope);
    }
    (NetworkBodyConsumption::Pending(promise), cancel_handle)
}

fn chunk_callback_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let consumer = Consumer(v8::Local::try_from(args.data()).expect("body read step owner"));
    let Ok(chunk) = v8::Local::<v8::Uint8Array>::try_from(args.get(0)) else {
        let error = v8::Exception::type_error(
            scope,
            v8str(scope, "ReadableStream body chunks must be Uint8Array"),
        );
        consumer.finish(scope, Some(error));
        return;
    };
    if chunk
        .buffer(scope)
        .is_some_and(|buffer| buffer.was_detached())
    {
        let error = v8::Exception::type_error(
            scope,
            v8str(scope, "ReadableStream body chunk has a detached buffer"),
        );
        consumer.finish(scope, Some(error));
        return;
    }
    // Snapshot the represented bytes now, including view offset and length.
    // A subsequent pull, enqueue, or callback may mutate or detach this chunk.
    let mut bytes = vec![0; chunk.byte_length()];
    let written = chunk.copy_contents(&mut bytes);
    bytes.truncate(written);
    let sink_id = consumer.sink_id(scope);
    if let Ok(chunks) = v8::Local::<v8::Array>::try_from(consumer.value(scope, CHUNKS)) {
        let collected = if sink_id.is_some() {
            bytes.clone()
        } else {
            std::mem::take(&mut bytes)
        };
        let buffer =
            blob::array_buffer_from_bytes(scope, collected).expect("chunk copy must allocate");
        chunks
            .set_index(scope, chunks.length(), buffer.into())
            .expect("private chunk list must append");
    }
    if let Some(id) = sink_id {
        // Streaming response delivery first publishes its head and cancel
        // handle. Host network enqueue paths can also hold a mutable worker
        // borrow: invoke their chunk consumer after that delivery returns.
        SINKS.with_borrow_mut(|sinks| {
            if let Some(sink) = sinks.get_mut(&id) {
                debug_assert!(sink.chunk.is_none());
                sink.chunk = Some(bytes);
            }
        });
        let callback = v8::Function::builder(deliver_chunk_callback)
            .data(consumer.0.into())
            .build(scope)
            .expect("body chunk delivery callback must allocate");
        scope.enqueue_microtask(callback);
    } else {
        consumer.read(scope);
    }
}

fn deliver_chunk_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let consumer = Consumer(v8::Local::try_from(args.data()).expect("body chunk delivery owner"));
    if consumer.flag(scope, FINISHED) {
        return;
    }
    let Some((write, chunk)) = consumer.sink_id(scope).and_then(|id| {
        SINKS.with_borrow_mut(|sinks| {
            let sink = sinks.get_mut(&id)?;
            Some((sink.write.clone(), sink.chunk.take()?))
        })
    }) else {
        return;
    };
    let owner = v8::Local::try_from(consumer.value(scope, BODY_OWNER))
        .expect("body sink must retain its owner");
    let acknowledgement = {
        let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
        let scope = &mut try_catch.init();
        let result = write(scope, owner, chunk);
        scope.exception().map_or(result, Err)
    };
    match acknowledgement {
        Ok(Some(acknowledgement)) => consumer.read_after(scope, acknowledgement),
        Ok(None) => consumer.read(scope),
        Err(error) => consumer.finish(scope, Some(error)),
    }
}

fn forwarded_chunk_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    Consumer(v8::Local::try_from(args.data()).expect("body sink acknowledgement owner"))
        .read(scope);
}

fn close_callback_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    Consumer(v8::Local::try_from(args.data()).expect("body read step owner")).finish(scope, None);
}

fn error_callback_step<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    Consumer(v8::Local::try_from(args.data()).expect("body read step owner"))
        .finish(scope, Some(args.get(0)));
}

fn materialize_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let consumer = Consumer(v8::Local::try_from(args.data()).expect("body materialization owner"));
    let resolver = v8::Local::<v8::Object>::try_from(consumer.value(scope, RESOLVER))
        .expect("body materialization resolver");
    // SAFETY: the private slot is initialized only from PromiseResolver::new
    // and is cleared after this single completion callback.
    let resolver = unsafe { v8::Local::<v8::PromiseResolver>::cast_unchecked(resolver) };
    let context = resolver
        .get_creation_context(scope)
        .expect("Body promise realm");
    let scope = &mut v8::ContextScope::new(scope, context);
    let sink_id = consumer.sink_id(scope);
    if let Some(id) = sink_id {
        SINKS.with_borrow_mut(|sinks| sinks.remove(&id));
    }
    if !consumer.flag(scope, SUCCEEDED) {
        let error = consumer.value(scope, REASON);
        let _ = resolver.reject(scope, error);
        if sink_id.is_some() {
            let stream = consumer.stream(scope);
            // A source error has already ended the stream. Cancel a failed
            // sink's branch without waiting for any other consumer to finish.
            if readable_stream_error(scope, stream).is_none() {
                let try_catch = std::pin::pin!(v8::TryCatch::new(scope));
                let scope = &mut try_catch.init();
                if let Some(result) = cancel_readable_stream(scope, stream, error) {
                    suppress_promise_unhandled_rejection(scope, result);
                }
            }
        }
    } else if consumer.value(scope, KIND).is_null_or_undefined() {
        let value = v8::undefined(scope);
        let _ = resolver.resolve(scope, value.into());
    } else {
        let chunks = consumer.array(scope, CHUNKS);
        let mut bytes = Vec::new();
        for index in 0..chunks.length() {
            let chunk = chunks
                .get_index(scope, index)
                .expect("body chunk copy must exist");
            bytes.extend(
                blob::buffer_source_bytes_from_value(scope, chunk).expect("body chunk bytes"),
            );
        }
        let kind = match consumer
            .value(scope, KIND)
            .to_rust_string_lossy(scope)
            .as_str()
        {
            "text" => NetworkBodyConsumptionKind::Text,
            "json" => NetworkBodyConsumptionKind::Json,
            "arrayBuffer" => NetworkBodyConsumptionKind::ArrayBuffer,
            "bytes" => NetworkBodyConsumptionKind::Bytes,
            "blob" => NetworkBodyConsumptionKind::Blob,
            "formData" => NetworkBodyConsumptionKind::FormData,
            _ => unreachable!("body materialization kind is private"),
        };
        let object = v8::Local::try_from(consumer.value(scope, BODY_OWNER))
            .expect("body materialization owner must exist");
        let kind = PendingBodyMaterializationKind::new(scope, object, kind);
        resolve_body_materialization(scope, resolver, bytes, kind, None);
    }
    let null = v8::null(scope).into();
    for slot in [
        BODY_OWNER,
        DESTINATION,
        STREAM,
        RESOLVER,
        CHUNKS,
        SINK,
        STEPS,
        REASON,
    ] {
        set_private_value(scope, consumer.0, slot, null);
    }
}
