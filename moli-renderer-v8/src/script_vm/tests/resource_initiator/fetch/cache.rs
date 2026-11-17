use super::*;
use crate::types::SubresourceInterceptionClasses;
use moli_fetch_types::{FetchResponseHead, FetchResponseMetadata, FetchResponseType};
use moli_file_api::{BlobData, BlobReadCompletion, BlobSource};
use moli_storage_service::{
    CacheStorageBucket, CacheStorageClient, CacheStorageOperation, CacheStorageResult,
    StorageBucketCacheQuery,
};
use std::{
    io,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

const CACHE_BODY: &[u8] = b"hidden cached body";

#[derive(Debug)]
struct CountedCacheBody {
    reads: AtomicUsize,
    fail: bool,
}

impl BlobSource for CountedCacheBody {
    fn read(&self, range: Range<usize>, complete: BlobReadCompletion) {
        self.reads.fetch_add(1, Ordering::Relaxed);
        complete(if self.fail {
            Err(io::Error::other("injected cached body read failure"))
        } else {
            Ok(CACHE_BODY[range].to_vec())
        });
    }
}

#[tokio::test]
async fn cache_storage_filtered_blob_clone_keeps_independent_lazy_streams() {
    for (response_type, fail) in [
        (FetchResponseType::Opaque, false),
        (FetchResponseType::OpaqueRedirect, true),
    ] {
        let url = Url::parse("https://cache-filtered-clone.test/").unwrap();
        let loader = static_http_loader(std::iter::empty::<String>());
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(url.as_str(), &loader);
        let body = Arc::new(CountedCacheBody {
            reads: AtomicUsize::new(0),
            fail,
        });
        vm.with_default_context_scope(|scope, _| {
            let response = crate::network_host::build_filtered_cached_response_object(
                scope,
                FetchResponseHead {
                    body_is_null: false,
                    metadata: FetchResponseMetadata {
                        response_type,
                        timing_allow_passed: false,
                        url_list: vec![url.clone()],
                        redirected: false,
                        ..Default::default()
                    },
                    status: if fail { 302 } else { 200 },
                    status_text: String::new(),
                    headers: Vec::new(),
                },
                BlobData::from_source(body.clone(), CACHE_BODY.len()),
            )
            .unwrap();
            let name = crate::util::v8str(scope, "filteredResponse");
            assert_eq!(
                scope
                    .get_current_context()
                    .global(scope)
                    .set(scope, name.into(), response.into()),
                Some(true),
            );
            Ok(())
        })
        .unwrap();
        vm.exec("globalThis.filteredCopy = filteredResponse.clone();", None)
            .unwrap();
        assert_eq!(body.reads.load(Ordering::Relaxed), 0);

        vm.exec(
            r#"
            globalThis.result = 'pending';
            (async () => {
                const cache = await caches.open('filtered');
                const names = ['/original', '/copy'];
                const outcomes = await Promise.all([filteredResponse, filteredCopy].map(
                    (response, i) => cache.put(names[i], response).then(
                        () => 'stored', error => error.name
                    )
                ));
                return [...outcomes, (await cache.keys()).length].join('|');
            })().then(value => result = value, error => result = String(error));
            "#,
            None,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(result !== 'pending')",
            "true",
            "filtered Blob consumption",
        )
        .await;
        assert_eq!(body.reads.load(Ordering::Relaxed), 2);
        if fail {
            assert_eq!(
                vm.eval("result").unwrap(),
                "NotReadableError|NotReadableError|0"
            );
            continue;
        }
        assert_eq!(vm.eval("result").unwrap(), "stored|stored|2");

        let client = CacheStorageClient::new(vm.storage_bucket_store_for_test());
        let key = moli_storage_key::MoliStorageKey::first_party_from_url(&url, None);
        let bucket = CacheStorageBucket::default_for(key.serialized_storage_key());
        for path in ["original", "copy"] {
            let (send, receive) = tokio::sync::oneshot::channel();
            client
                .dispatch(
                    CacheStorageOperation::StorageMatch(
                        bucket.clone(),
                        Some("filtered".into()),
                        StorageBucketCacheQuery {
                            request_url: url.join(path).unwrap().to_string(),
                            method: "GET".to_owned(),
                            headers: Vec::new(),
                            ignore_search: false,
                            ignore_method: false,
                            ignore_vary: false,
                        },
                    ),
                    move |result| {
                        let _ = send.send(result);
                    },
                )
                .unwrap();
            let CacheStorageResult::Responses(responses) = receive.await.unwrap().unwrap() else {
                panic!("expected a cached response");
            };
            assert_eq!(responses.len(), 1);
            assert_eq!(responses[0].body.read_blocking().unwrap(), CACHE_BODY);
        }
    }
}

#[tokio::test]
async fn cache_storage_quota_rejection_cancels_author_stream() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://cache-quota-author.test/",
        &loader,
    );
    vm.exec(
        r#"
        globalThis.result = 'pending';
        (async () => {
            const bucket = await navigator.storageBuckets.open('limited', {quota: 131072});
            const cache = await bucket.caches.open('limited');
            let pulls = 0, cancels = 0, cancelReason;
            const stream = new ReadableStream({
                pull(controller) {
                    if (++pulls === 1) controller.enqueue(new Uint8Array(262144));
                },
                cancel(reason) {
                    ++cancels;
                    cancelReason = reason;
                    throw new Error('injected cancellation error');
                }
            }, {highWaterMark: 0});
            try {
                await cache.put('/entry', new Response(stream));
                return 'stored';
            } catch (error) {
                return [error.name, pulls, cancels, cancelReason === error,
                    (await cache.keys()).length].join('|');
            }
        })().then(value => result = value, error => result = String(error));
        "#,
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(result !== 'pending')",
        "true",
        "Cache quota failure on author body",
    )
    .await;
    assert_eq!(vm.eval("result").unwrap(), "QuotaExceededError|1|1|true|0");
}

#[tokio::test]
async fn cache_storage_quota_rejection_releases_only_its_fetch_branch() {
    let loader = static_http_loader(std::iter::empty::<String>());
    for cloned in [false, true] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://cache-quota-fetch.test/",
            &loader,
        );
        vm.set_fetch_subresource_interception(SubresourceInterceptionClasses::for_resource_type(
            crate::types::SubresourceResourceType::Fetch,
        ));
        vm.exec(
            r#"
            navigator.storageBuckets.open('limited', {quota: 131072})
                .then(bucket => bucket.caches.open('limited'))
                .then(cache => globalThis.cache = cache);
            "#,
            None,
        )
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(!!globalThis.cache)",
            "true",
            "open limited CacheStorage",
        )
        .await;
        vm.exec(
            &format!(
                r#"
                globalThis.putResult = 'pending';
                fetch('/asset').then(response => {{
                    globalThis.retainedResponse = response;
                    if ({cloned}) globalThis.sibling = response.clone();
                    return cache.put('/entry', response);
                }}).then(() => putResult = 'stored', error => putResult = error.name);
                "#,
            ),
            None,
        )
        .unwrap();
        let request = vm.take_pending_subresource_fetch_infos().pop().unwrap();
        let body_source_id = crate::network_host::new_network_body_source_id();
        let head = crate::protocol_types::NavigationResponse::from_text_body(
            request.url.clone(),
            200,
            vec![("Content-Type".into(), b"text/plain".to_vec())],
            String::new(),
        )
        .head();
        vm.start_streaming_async_subresource_fetch(
            crate::types::AsyncSubresourceStreamingStarted {
                capture: None,
                internal_id: request.internal_id,
                request_url: request.url,
                request_method: request.method,
                request_headers: request.request_headers,
                request_body: None,
                skip_fetch_security_validation: false,
                response_filter: None,
                body_source_id,
                head,
                network_request_headers: None,
            },
        )
        .unwrap();
        vm.append_streaming_async_subresource_fetch_chunk(body_source_id, vec![b'a'; 256 * 1024]);
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(putResult !== 'pending')",
            "true",
            "Cache quota failure on Fetch body",
        )
        .await;
        assert_eq!(vm.eval("putResult").unwrap(), "QuotaExceededError");
        assert_eq!(
            vm._context_host
                .borrow()
                .streaming_subresource_body_binding_by_body_source_id(body_source_id)
                .is_some(),
            cloned,
        );
        vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"tail".to_vec());
        if cloned {
            vm.finish_streaming_async_subresource_fetch(
                request.internal_id,
                body_source_id,
                Ok(()),
            )
            .unwrap();
            vm.exec(
                r#"
                globalThis.siblingResult = 'pending';
                sibling.text().then(text => siblingResult = text === 'a'.repeat(262144) + 'tail'
                    ? 'complete' : 'wrong body', error => siblingResult = String(error));
                "#,
                None,
            )
            .unwrap();
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "siblingResult",
                "complete",
                "Fetch clone after Cache quota failure",
            )
            .await;
        } else {
            assert!(
                !vm._context_host
                    .borrow()
                    .pending_network_body_sources
                    .contains_key(&body_source_id)
            );
        }
    }
}

#[tokio::test]
async fn cached_fetch_keeps_timing_authorization_for_ready_and_pending_bodies() {
    let document = Url::parse("https://cache-timing.test/page").unwrap();
    let url = Url::parse("https://cross.test/asset").unwrap();
    let start = Url::parse("https://cache-timing.test/redirect").unwrap();
    for (mode, streaming) in [("cors", false), ("cors", true), ("no-cors", false)] {
        for timing_allowed in [false, true] {
            let loader = static_http_loader(std::iter::empty::<String>());
            let mut vm =
                new_storage_page_task_executor_test_vm_with_loader(document.as_str(), &loader);
            vm.set_fetch_subresource_interception(
                SubresourceInterceptionClasses::for_resource_type(
                    crate::types::SubresourceResourceType::Fetch,
                ),
            );
            vm.exec(
                "caches.open('timing').then(cache=>globalThis.cache=cache)",
                None,
            )
            .unwrap();
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "String(!!globalThis.cache)",
                "true",
                "cache-timing-open",
            )
            .await;
            vm.exec(
                r#"
                Object.defineProperty(Array.prototype, '1', {
                    configurable: true,
                    set(value) {
                        if (typeof value === 'string' && value.startsWith('https://cross.test/')) {
                            globalThis.leakedResponseUrl = value;
                        }
                        Object.defineProperty(this, '1', {
                            value, writable: true, configurable: true, enumerable: true
                        });
                    }
                });
            "#,
                None,
            )
            .unwrap();
            vm.exec(
                &format!(
                    r#"
                globalThis.putStarted=false; globalThis.putDone=false;
                fetch('{start}',{{mode:'{mode}'}}).then(response=>{{
                    cache.put('/entry',response.clone()).then(async()=>{{
                        globalThis.cached=await cache.match('/entry');putDone=true;
                    }});
                    putStarted=true;
                }});
            "#
                ),
                None,
            )
            .unwrap();
            let request = vm.take_pending_subresource_fetch_infos().pop().unwrap();
            let mut headers = vec![
                (
                    "Content-Type".to_owned(),
                    if mode == "cors" {
                        b"text/plain".to_vec()
                    } else {
                        b"application/javascript".to_vec()
                    },
                ),
                ("Access-Control-Allow-Origin".to_owned(), b"*".to_vec()),
            ];
            if timing_allowed {
                headers.push(("Timing-Allow-Origin".to_owned(), b"*".to_vec()));
            }
            let mut response = crate::protocol_types::NavigationResponse::from_text_body(
                url.clone(),
                200,
                headers,
                "body".to_owned(),
            );
            response.redirected = true;
            response.redirect_chain.push(moli_fetch::RedirectInfo {
                source: moli_fetch::RedirectSource::Network,
                from_url: start.clone(),
                to_url: url.clone(),
                status: 302,
                headers: Vec::new(),
                network_extra_info_available: false,
                request_extra_info: None,
                dispatched_request: None,
                response_extra_info: None,
                redirect_has_extra_info: false,
                request_cookie_report: None,
                cookie_set_reports: Vec::new(),
                from_cache: false,
                network_metadata: Default::default(),
            });
            if streaming {
                let body_source_id = crate::network_host::new_network_body_source_id();
                vm.start_streaming_async_subresource_fetch(
                    crate::types::AsyncSubresourceStreamingStarted {
                        capture: None,
                        internal_id: request.internal_id,
                        request_url: request.url.clone(),
                        request_method: request.method.clone(),
                        request_headers: request.request_headers.clone(),
                        request_body: None,
                        skip_fetch_security_validation: false,
                        response_filter: None,
                        body_source_id,
                        head: response.head(),
                        network_request_headers: None,
                    },
                )
                .unwrap();
                vm.exec("0", None).unwrap();
                assert_eq!(vm.eval("String(putStarted)").unwrap(), "true");
                assert_eq!(
                    vm.eval("String(putDone)").unwrap(),
                    "false",
                    "Cache.put must await the unfinished body"
                );
                vm.append_streaming_async_subresource_fetch_chunk(body_source_id, b"body".to_vec());
                vm.finish_streaming_async_subresource_fetch(
                    request.internal_id,
                    body_source_id,
                    Ok(()),
                )
                .unwrap();
            } else {
                finish_fetch(&mut vm, &request, response, false);
            }
            advance_page_task_executor_until_eval_equals(
                &mut vm,
                &loader,
                "String(putDone)",
                "true",
                "cache-timing-put",
            )
            .await;
            assert_eq!(
                vm.eval("String(cached.headers.has('timing-allow-origin'))")
                    .unwrap(),
                "false"
            );
            if mode == "no-cors" {
                assert_eq!(
                    vm.eval("String(globalThis.leakedResponseUrl)").unwrap(),
                    "undefined",
                    "private opaque URLs must not reach Array.prototype setters"
                );
                assert_eq!(vm.eval("cached.url").unwrap(), "");
            }
            let context = vm.current_main_world().unwrap().context.clone();
            vm.renderer_document_isolate
                .with_entered_renderer_document_isolate(|isolate| {
                    let handles = std::pin::pin!(v8::HandleScope::new(isolate));
                    let scope = &mut handles.init();
                    let context = v8::Local::new(scope, &context);
                    let scope = &mut v8::ContextScope::new(scope, context);
                    let key = v8::String::new(scope, "cached").unwrap();
                    let cached = context.global(scope).get(scope, key.into()).unwrap();
                    let (head, _) = crate::network_host::materialize_response_object_head(
                        scope, cached, "test",
                    )
                    .unwrap();
                    assert_eq!(
                        head.metadata.response_type.as_str(),
                        if mode == "cors" { "cors" } else { "opaque" }
                    );
                    assert_eq!(head.metadata.url_list, [start.clone(), url.clone()]);
                    assert!(head.metadata.redirected);
                    assert_eq!(head.metadata.final_url(), Some(&url));
                    assert_eq!(
                        head.metadata.timing_allow_passed, timing_allowed,
                        "mode={mode}, streaming={streaming}"
                    );
                    Ok(())
                })
                .unwrap();
        }
    }
}
