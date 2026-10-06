use super::*;
use crate::network_host::BodyChunkSink;
use moli_storage_service::{
    CacheStorageBucket, CacheStorageCache, CacheStorageClient, CacheStorageOperation,
    CacheStorageResult, CacheStorageWrite,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

const CACHE_BINDING: &str = "moli.CacheStorage.binding";
const MANY_RESPONSES: &str = "moli.CacheStorage.manyResponses";
const PUT_OWNER: &str = "moli.CacheStorage.putOwner";
const PUT_RESULT: &str = "moli.CacheStorage.putResult";
const CHUNK_SIZE: usize = 256 * 1024;

#[derive(Clone)]
enum CacheBinding {
    StorageBucket(super::StorageBucketIdentity),
    Bucket(CacheStorageBucket),
    Cache(CacheStorageCache),
    Put(Rc<RefCell<CachePutOperation>>),
}

#[derive(Default)]
struct CachePutOperation {
    write: Option<CacheStorageWrite>,
    buffer: Vec<u8>,
    chunk: bytes::Bytes,
}

thread_local! {
    static NEXT_BINDING: Cell<u64> = const { Cell::new(1) };
    static BINDINGS: RefCell<HashMap<u64, CacheBinding>> = RefCell::new(HashMap::new());
}

fn bind_cache_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    binding: CacheBinding,
) {
    let id = NEXT_BINDING.with(|counter| {
        let id = counter.get();
        counter.set(id.checked_add(1).expect("cache wrapper IDs exhausted"));
        id
    });
    let slot = v8::BigInt::new_from_u64(scope, id);
    set_private_value(scope, object, CACHE_BINDING, slot.into());
    BINDINGS.with_borrow_mut(|bindings| bindings.insert(id, binding));
    crate::v8_finalizer::track_context_owned_v8_finalizer(scope, object, move || {
        BINDINGS.with_borrow_mut(|bindings| bindings.remove(&id));
    });
}

fn binding_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<u64> {
    let value = get_private_value(scope, object, CACHE_BINDING)?;
    let id = v8::Local::<v8::BigInt>::try_from(value).ok()?;
    let (value, lossless) = id.u64_value();
    lossless.then_some(value)
}

fn cache_binding<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<CacheBinding> {
    let id = binding_id(scope, object)?;
    BINDINGS.with_borrow(|bindings| bindings.get(&id).cloned())
}

pub(super) fn bind_storage_bucket<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    handle: super::StorageBucketIdentity,
) {
    bind_cache_object(scope, object, CacheBinding::StorageBucket(handle));
}

pub(super) fn storage_bucket_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
) -> Option<super::StorageBucketIdentity> {
    match cache_binding(scope, object)? {
        CacheBinding::StorageBucket(handle) => Some(handle),
        _ => None,
    }
}

pub(super) fn build_cache_storage_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bucket: CacheStorageBucket,
) -> v8::Local<'s, v8::Object> {
    let prototype =
        crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, "CacheStorage")
            .expect("CacheStorage intrinsic prototype should be available");
    let object = StorageBucketCacheStorageObjectDeclaration::new(prototype)
        .bind(scope)
        .expect("CacheStorage declaration should bind");
    bind_cache_object(scope, object, CacheBinding::Bucket(bucket));
    object
}

fn build_cache_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    cache: CacheStorageCache,
) -> v8::Local<'s, v8::Object> {
    let prototype = crate::context_bootstrap::ensure_intrinsic_interface_prototype(scope, "Cache")
        .expect("Cache intrinsic prototype should be available");
    let object = StorageBucketCacheObjectDeclaration::new(prototype)
        .bind(scope)
        .expect("Cache declaration should bind");
    bind_cache_object(scope, object, CacheBinding::Cache(cache));
    object
}

pub(super) fn cache_storage_bucket<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
) -> Option<CacheStorageBucket> {
    match cache_binding(scope, object) {
        Some(CacheBinding::Bucket(bucket)) => Some(bucket),
        _ => {
            reject_storage_bucket_invalid_state(scope, resolver, method);
            None
        }
    }
}

pub(super) fn cache_handle<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    object: v8::Local<'s, v8::Object>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    method: &'static str,
) -> Option<CacheStorageCache> {
    match cache_binding(scope, object) {
        Some(CacheBinding::Cache(cache)) => Some(cache),
        _ => {
            reject_storage_bucket_invalid_state(scope, resolver, method);
            None
        }
    }
}

pub(super) fn dispatch_cache_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    operation: CacheStorageOperation,
) {
    let Some(store) = current_storage_bucket_store(scope) else {
        reject_type_error(scope, resolver, "CacheStorage is unavailable.");
        return;
    };
    crate::context_bootstrap::storage_tasks::dispatch_storage_promise(
        scope,
        resolver,
        operation.locator(),
        |sink| {
            CacheStorageClient::new(store).dispatch(operation, move |result| {
                sink.send(crate::storage_task::StorageTaskResult::CacheStorage(result));
            })
        },
        "CacheStorage has no asynchronous owner.",
        "Could not dispatch the cache operation.",
    );
}

pub(super) fn set_cache_many_responses<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
) {
    set_private_value(
        scope,
        resolver.into(),
        MANY_RESPONSES,
        v8::Boolean::new(scope, true).into(),
    );
}

pub(in crate::context_bootstrap) fn settle_cache_storage_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    result: Result<CacheStorageResult, String>,
) {
    let value = match result {
        Err(error) => {
            if error == "CacheStorage bucket no longer exists" {
                reject_storage_bucket_unknown_error(scope, resolver, "cache");
            } else {
                reject_type_error(scope, resolver, &error);
            }
            return;
        }
        Ok(CacheStorageResult::Opened(cache)) => build_cache_object(scope, cache).into(),
        Ok(CacheStorageResult::Boolean(value)) => v8::Boolean::new(scope, value).into(),
        Ok(CacheStorageResult::CacheNames(names)) => {
            let values = names
                .iter()
                .map(|name| {
                    v8::String::new_from_two_byte(scope, name.as_utf16(), v8::NewStringType::Normal)
                        .map(v8::Local::into)
                        .expect("Cache name must fit in a V8 string")
                })
                .collect::<Vec<v8::Local<v8::Value>>>();
            v8::Array::new_with_elements(scope, &values).into()
        }
        Ok(CacheStorageResult::Estimate(usage)) => new_storage_estimate(
            scope,
            usage.total(),
            usage.indexed_db,
            usage.cache_storage,
            usage.opfs,
            usage.quota,
        )
        .into(),
        Ok(CacheStorageResult::Requests(requests)) => {
            let Some(values) = cache_entries_to_request_array(scope, &requests) else {
                reject_type_error(
                    scope,
                    resolver,
                    "Cache.keys could not build the request list.",
                );
                return;
            };
            if values.set_integrity_level(scope, v8::IntegrityLevel::Frozen) != Some(true) {
                reject_type_error(scope, resolver, "Cache.keys could not freeze its result.");
                return;
            }
            values.into()
        }
        Ok(CacheStorageResult::Responses(responses)) => {
            let many = get_private_value(scope, resolver.into(), MANY_RESPONSES)
                .is_some_and(|value| value.is_true());
            let mut values = Vec::with_capacity(responses.len());
            for response in responses {
                let Some(response) = build_storage_bucket_cached_response_object(scope, response)
                else {
                    reject_type_error(scope, resolver, "Cache could not build a Response.");
                    return;
                };
                values.push(response.into());
            }
            if many {
                let values = v8::Array::new_with_elements(scope, &values);
                if values.set_integrity_level(scope, v8::IntegrityLevel::Frozen) != Some(true) {
                    reject_type_error(
                        scope,
                        resolver,
                        "Cache.matchAll could not freeze its result.",
                    );
                    return;
                }
                values.into()
            } else {
                values
                    .first()
                    .copied()
                    .unwrap_or_else(|| v8::undefined(scope).into())
            }
        }
        Ok(CacheStorageResult::WriteStarted(write)) => {
            if let Some(operation) = put_operation(scope, resolver.into()) {
                operation.borrow_mut().write = Some(write);
            }
            v8::undefined(scope).into()
        }
        Ok(CacheStorageResult::WriteFinished(StorageBucketCachePutOutcome::QuotaExceeded {
            quota,
            requested,
        })) => {
            reject_storage_bucket_quota_exceeded(scope, resolver, quota, requested);
            return;
        }
        Ok(CacheStorageResult::WriteFinished(StorageBucketCachePutOutcome::Duplicate)) => {
            let error = crate::context_bootstrap::new_dom_exception_value(
                scope,
                "Cache batch contains duplicate requests.",
                "InvalidStateError",
            );
            let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
            return;
        }
        Ok(CacheStorageResult::WriteFinished(StorageBucketCachePutOutcome::Stale)) => {
            reject_storage_bucket_unknown_error(scope, resolver, "cache.put");
            return;
        }
        Ok(CacheStorageResult::Complete) => {
            // Each append acknowledges one fragment of the source chunk.
            let owner = get_private_value(scope, resolver.into(), PUT_OWNER)
                .and_then(|value| v8::Local::try_from(value).ok())
                .expect("cache append completion has a write owner");
            write_chunk_fragment(scope, owner, resolver);
            return;
        }
        Ok(CacheStorageResult::WriteFinished(StorageBucketCachePutOutcome::Stored)) => {
            v8::undefined(scope).into()
        }
    };
    let _ = moli_v8_util::js::pending::resolve(scope, resolver, value);
}

pub(super) fn write_cache_response<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resolver: v8::Local<'s, v8::PromiseResolver>,
    cache: CacheStorageCache,
    request: CacheRequestInfo,
    head: crate::network_host::MaterializedResponseHead,
    response: v8::Local<'s, v8::Object>,
) {
    let Some(begin) = v8::PromiseResolver::new(scope) else {
        reject_type_error(scope, resolver, "Cache could not begin a write.");
        return;
    };
    let owner = begin.into();
    bind_cache_object(scope, owner, CacheBinding::Put(Rc::default()));
    set_private_value(scope, owner, PUT_RESULT, resolver.into());
    let admission = begin.get_promise(scope);
    let sink = BodyChunkSink {
        write: Rc::new(write_cache_body_chunk),
        admission: Some(admission),
    };
    let read =
        match crate::network_host::consume_response_body_into_sink(scope, response, owner, sink) {
            Ok(read) => read.unwrap_or(admission),
            Err(error) => {
                discard_put(scope, owner);
                let _ = moli_v8_util::js::pending::reject(scope, resolver, error);
                return;
            }
        };
    let complete = continuation(scope, owner, commit_cache_put);
    let failed = continuation(scope, owner, fail_cache_put);
    let _ = moli_v8_util::js::pending::then2(scope, read, complete, failed);
    dispatch_cache_operation(
        scope,
        begin,
        CacheStorageOperation::BeginWrite(
            cache,
            request.url,
            StorageBucketCachedRequest {
                method: request.method,
                headers: request.headers,
            },
            head,
        ),
    );
}

fn discard_put<'s>(scope: &mut v8::PinScope<'s, '_>, owner: v8::Local<'s, v8::Object>) {
    if let Some(id) = binding_id(scope, owner) {
        BINDINGS.with_borrow_mut(|bindings| bindings.remove(&id));
    }
}

fn put_operation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> Option<Rc<RefCell<CachePutOperation>>> {
    match cache_binding(scope, owner)? {
        CacheBinding::Put(operation) => Some(operation),
        _ => None,
    }
}

fn fail_cache_put<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let owner = v8::Local::try_from(args.data()).expect("cache put owner");
    discard_put(scope, owner);
    let resolver = put_resolver(scope, owner);
    let _ = moli_v8_util::js::pending::reject(scope, resolver, args.get(0));
}

fn commit_cache_put<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue<'_, v8::Value>,
) {
    let owner = v8::Local::try_from(args.data()).expect("cache put owner");
    let resolver = put_resolver(scope, owner);
    let write = put_operation(scope, owner).and_then(|operation| {
        let mut operation = operation.borrow_mut();
        let write = operation.write.take()?;
        Some(CacheStorageOperation::Commit(
            write,
            std::mem::take(&mut operation.buffer),
        ))
    });
    discard_put(scope, owner);
    if let Some(write) = write {
        dispatch_cache_operation(scope, resolver, write);
    } else {
        reject_type_error(scope, resolver, "Cache write is unavailable.");
    }
}

fn write_cache_body_chunk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    bytes: Vec<u8>,
) -> Result<Option<v8::Local<'s, v8::Promise>>, v8::Local<'s, v8::Value>> {
    let operation = put_operation(scope, owner).ok_or_else(|| {
        v8::Exception::type_error(scope, v8str(scope, "Cache write is unavailable."))
    })?;
    {
        let mut operation = operation.borrow_mut();
        debug_assert!(operation.chunk.is_empty());
        operation.chunk = bytes.into();
    }
    let done = v8::PromiseResolver::new(scope).ok_or_else(|| {
        v8::Exception::type_error(scope, v8str(scope, "Cache could not begin a chunk write."))
    })?;
    set_private_value(scope, done.into(), PUT_OWNER, owner.into());
    write_chunk_fragment(scope, owner, done);
    Ok(Some(done.get_promise(scope)))
}

fn write_chunk_fragment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
    done: v8::Local<'s, v8::PromiseResolver>,
) {
    let batch = put_operation(scope, owner).and_then(|operation| {
        let CachePutOperation {
            write,
            buffer,
            chunk,
        } = &mut *operation.borrow_mut();
        let write = write.as_ref()?;
        if chunk.is_empty() {
            return Some(None);
        }
        let length = chunk.len().min(CHUNK_SIZE - buffer.len());
        buffer.extend_from_slice(&chunk.split_to(length));
        Some(
            (buffer.len() == CHUNK_SIZE)
                .then(|| CacheStorageOperation::Append(write.clone(), std::mem::take(buffer))),
        )
    });
    match batch {
        Some(Some(batch)) => dispatch_cache_operation(scope, done, batch),
        Some(None) => {
            let _ = moli_v8_util::js::pending::resolve(scope, done, v8::undefined(scope).into());
        }
        None => reject_type_error(scope, done, "Cache write is unavailable."),
    }
}

fn put_resolver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::PromiseResolver> {
    let value = get_private_value(scope, owner, PUT_RESULT).expect("cache put resolver");
    // This slot holds only the native resolver created by cache.put().
    unsafe { v8::Local::<v8::PromiseResolver>::cast_unchecked(value) }
}

fn continuation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Object>,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> v8::Local<'s, v8::Function> {
    v8::Function::builder(callback)
        .data(data.into())
        .build(scope)
        .expect("cache continuation allocation")
}
