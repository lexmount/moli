use std::{pin::pin, time::Duration};

use crate::{
    page_task_queue::{RendererOwnerWakeSender, RendererPageV8ForegroundTaskSource},
    runtime::{PageId, RendererPageToken},
    script_vm::RendererIsolateHandle,
};

fn page_source(id: u64) -> RendererPageV8ForegroundTaskSource {
    let (wake, _receiver) = tokio::sync::mpsc::unbounded_channel();
    RendererPageV8ForegroundTaskSource::new(RendererOwnerWakeSender::new(
        wake,
        RendererPageToken::new_for_testing(PageId::new_for_testing(id)),
    ))
}

fn evaluate(
    isolate: &RendererIsolateHandle,
    context: &v8::Global<v8::Context>,
    source: &str,
) -> String {
    isolate
        .with_entered_renderer_document_isolate(|isolate| {
            let scope = pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = v8::Local::new(scope, context);
            let scope = &mut v8::ContextScope::new(scope, context);
            let source = v8::String::new(scope, source).unwrap();
            let script = v8::Script::compile(scope, source, None).unwrap();
            Ok(
                crate::script_execution::execute_compiled_script(scope, script)
                    .unwrap()
                    .to_rust_string_lossy(scope),
            )
        })
        .unwrap()
}

enum PageSourceRetirement {
    Clear,
    Drop,
    CancelSelectedTask,
}

async fn run_wasm_across_page_retirement(retirement: PageSourceRetirement) {
    crate::ensure_v8_for_test();
    let mut first = page_source(1);
    let mut second = page_source(2);
    let bootstrap =
        RendererIsolateHandle::new_standalone_without_owner_reservation_for_test(first.sender())
            .unwrap();
    let isolate = bootstrap.clone_renderer_document_isolate_handle_for_owner_retention();
    drop(bootstrap);
    let membership = first.sender().isolate_membership().unwrap();
    membership.admit_related_page(second.sender()).unwrap();
    assert!(membership.admit_related_page(second.sender()).is_err());
    let context = isolate
        .with_entered_renderer_document_isolate(|isolate| {
            let scope = pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            Ok(v8::Global::new(scope, context))
        })
        .unwrap();
    evaluate(
        &isolate,
        &context,
        "globalThis.completed = []; WebAssembly.compile(new Uint8Array([0,97,115,109,1,0,0,0])).then(() => completed.push('before')); 'started'",
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while !first.has_ready_task() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("V8 must post a concrete foreground task before retiring its destination");
    let accepted_order = first.next_ready_metadata().unwrap();
    // The scheduler can select a task before closing its Page, then cancel
    // the owner-local future before the selected task is executed.
    let cancel_selected = matches!(retirement, PageSourceRetirement::CancelSelectedTask);
    let selected_task = cancel_selected.then(|| first.pop_front().unwrap().1);
    if matches!(retirement, PageSourceRetirement::Clear) {
        first.clear();
        assert!(!first.has_ready_task());
        assert!(first.sender().isolate_membership().is_err());
    }
    drop(first);
    drop(selected_task);
    assert!(
        second.has_ready_task(),
        "accepted work must reach the surviving Page"
    );
    if !cancel_selected {
        assert_eq!(
            second.next_ready_metadata(),
            Some(accepted_order),
            "transferring a queued task must preserve its original arbitration order"
        );
    }
    let third = page_source(3);
    assert!(
        membership.admit_related_page(third.sender()).is_err(),
        "a retired source cannot admit another Page"
    );
    complete_wasm(&isolate, &context, &mut second, "1").await;
    evaluate(
        &isolate,
        &context,
        "WebAssembly.compile(new Uint8Array([0,97,115,109,1,0,0,0,0,2,1,120])).then(() => completed.push('after')); 'started'",
    );
    complete_wasm(&isolate, &context, &mut second, "2").await;
    assert_eq!(
        evaluate(&isolate, &context, "JSON.stringify(completed)"),
        r#"["before","after"]"#
    );
    second.clear();
    assert!(!second.has_ready_task());
}

async fn complete_wasm(
    isolate: &RendererIsolateHandle,
    context: &v8::Global<v8::Context>,
    source: &mut RendererPageV8ForegroundTaskSource,
    expected_count: &str,
) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some((_, task)) = source.pop_front() {
                isolate
                    .with_entered_renderer_document_isolate(|_| {
                        assert!(task.into_task().run());
                        Ok(())
                    })
                    .unwrap();
                isolate
                    .with_entered_renderer_document_isolate(|isolate| {
                        let scope = pin!(v8::HandleScope::new(isolate));
                        let scope = &mut scope.init();
                        let context = v8::Local::new(scope, context);
                        let scope = &mut v8::ContextScope::new(scope, context);
                        crate::script_vm::perform_window_microtask_checkpoint(scope);
                        Ok(())
                    })
                    .unwrap();
            }
            if evaluate(isolate, context, "completed.length") == expected_count {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both old and newly posted V8 work must complete through the surviving Page");
}

#[tokio::test]
async fn clearing_page_source_transfers_accepted_and_future_wasm_work() {
    run_wasm_across_page_retirement(PageSourceRetirement::Clear).await;
}

#[tokio::test]
async fn dropping_page_source_transfers_accepted_and_future_wasm_work() {
    run_wasm_across_page_retirement(PageSourceRetirement::Drop).await;
}

#[tokio::test]
async fn cancelling_selected_task_after_page_close_preserves_wasm_completion() {
    run_wasm_across_page_retirement(PageSourceRetirement::CancelSelectedTask).await;
}

#[tokio::test]
async fn retired_isolate_tasks_cannot_run_in_a_rebound_page_source() {
    crate::ensure_v8_for_test();
    let mut source = page_source(1);
    let bootstrap =
        RendererIsolateHandle::new_standalone_without_owner_reservation_for_test(source.sender())
            .unwrap();
    let old_isolate = bootstrap.clone_renderer_document_isolate_handle_for_owner_retention();
    drop(bootstrap);
    let old_context = old_isolate
        .with_entered_renderer_document_isolate(|isolate| {
            let scope = pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            Ok(v8::Global::new(scope, context))
        })
        .unwrap();
    evaluate(
        &old_isolate,
        &old_context,
        "WebAssembly.compile(new Uint8Array([0,97,115,109,1,0,0,0])); 'started'",
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while !source.has_ready_task() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        RendererIsolateHandle::new_standalone_without_owner_reservation_for_test(source.sender(),)
            .is_err(),
        "a source must not enter two live isolates"
    );
    old_isolate.unregister_renderer_document_isolate_platform();
    let retired_tasks = std::iter::from_fn(|| source.pop_front()).collect::<Vec<_>>();
    let bootstrap =
        RendererIsolateHandle::new_standalone_without_owner_reservation_for_test(source.sender())
            .unwrap();
    let current = bootstrap.clone_renderer_document_isolate_handle_for_owner_retention();
    drop(bootstrap);
    let mut discarded = 0;
    for (_, task) in retired_tasks {
        current
            .with_entered_renderer_document_isolate(|_| {
                assert!(!task.into_task().run());
                discarded += 1;
                Ok(())
            })
            .unwrap();
    }
    assert!(discarded > 0, "the test must exercise an accepted old task");
    let context = current
        .with_entered_renderer_document_isolate(|isolate| {
            let scope = pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            Ok(v8::Global::new(scope, context))
        })
        .unwrap();
    evaluate(
        &current,
        &context,
        "globalThis.completed = []; WebAssembly.compile(new Uint8Array([0,97,115,109,1,0,0,0])).then(() => completed.push('current')); 'started'",
    );
    complete_wasm(&current, &context, &mut source, "1").await;
    source.clear();
}

async fn assert_cpu_profile_survives_isolate_retirement(
    retire: impl FnOnce(RendererIsolateHandle),
) {
    crate::ensure_v8_for_test();
    let trace = moli_v8_platform::start_v8_cpu_trace(
        moli_v8_platform::V8CpuTraceConfiguration::bounded_for_trace_buffer(4 * 1024 * 1024),
    )
    .expect("CPU tracing should start before the page is created");
    let source = page_source(1);
    let bootstrap =
        RendererIsolateHandle::new_standalone_without_owner_reservation_for_test(source.sender())
            .unwrap();
    let isolate = bootstrap.clone_renderer_document_isolate_handle_for_owner_retention();
    drop(bootstrap);
    let context = isolate
        .with_entered_renderer_document_isolate(|isolate| {
            let scope = pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = v8::Context::new(scope, Default::default());
            Ok(v8::Global::new(scope, context))
        })
        .unwrap();
    evaluate(
        &isolate,
        &context,
        "function closedPageTraceHotFunction() { let value = 1; for (let i = 0; i < 20000000; i++) value = Math.imul(value + 3, 1103515245) | 0; return value; } closedPageTraceHotFunction();",
    );
    drop(context);
    // Page operations leave the isolate exited. Retirement must enter it to
    // flush the profiler even when Tracing.end has not been requested yet.
    retire(isolate);
    let result = tokio::time::timeout(Duration::from_secs(5), trace.stop().wait())
        .await
        .expect("CPU tracing should finish after the page retires");
    assert!(
        !result.data_loss_occurred(),
        "page retirement lost its profile"
    );
    assert_eq!(result.profiles().len(), 1);
    let profile = &result.profiles()[0];
    assert!(profile.sample_count() > 0);
    let profile: serde_json::Value = serde_json::from_slice(profile.profile_json()).unwrap();
    assert!(
        profile["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|node| { node["callFrame"]["functionName"] == "closedPageTraceHotFunction" })
    );
}

#[tokio::test]
async fn unregistering_document_isolate_preserves_cpu_trace_samples() {
    assert_cpu_profile_survives_isolate_retirement(|isolate| {
        isolate.unregister_renderer_document_isolate_platform();
    })
    .await;
}

#[tokio::test]
async fn dropping_document_isolate_preserves_cpu_trace_samples() {
    assert_cpu_profile_survives_isolate_retirement(drop).await;
}

#[tokio::test]
async fn fallback_reaps_abandoned_stream_result_on_next_owner_wake() {
    use std::sync::Arc;

    use crate::script_streaming::ClassicScriptStream;

    crate::ensure_v8_for_test();
    let mut source = page_source(1);
    let bootstrap =
        RendererIsolateHandle::new_standalone_without_owner_reservation_for_test(source.sender())
            .unwrap();
    let isolate = bootstrap.clone_renderer_document_isolate_handle_for_owner_retention();
    drop(bootstrap);
    let stream = ClassicScriptStream::try_new().unwrap();
    let mut candidates = vec![Arc::downgrade(&stream)];
    isolate.admit_classic_script_streams(&mut candidates);
    assert!(candidates.is_empty());
    assert_eq!(isolate.inner.borrow().script_streams.len(), 1);
    // Keep the worker waiting for bytes so the existing execution fallback is
    // deterministic. Cancelling the input lets the worker publish its result.
    assert!(isolate.take_ready_classic_script_stream(&stream).is_none());

    tokio::time::timeout(Duration::from_secs(5), async {
        while !isolate.inner.borrow().script_streams.is_empty() {
            if let Some((_, task)) = source.pop_front() {
                isolate.run_v8_foreground_task(task.into_task());
            } else {
                tokio::task::yield_now().await;
            }
        }
    })
    .await
    .expect("the completed artifact must be released without another preload");
}

#[tokio::test]
async fn isolate_retirement_services_stream_worker_gc_after_page_source_is_closed() {
    use std::{
        ffi::c_void,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
    };

    use super::{RendererIsolateHolder, V8ForegroundTaskWake, with_entered_owned_isolate};
    use crate::script_streaming::{ClassicScriptStream, ClassicScriptStreamTask};

    // V8 routes a pressure notification sent off the owner thread through
    // the same immediate foreground task runner as a background allocation
    // request. Hold publication until the owner actually services that GC.
    unsafe extern "C" {
        fn v8__Isolate__MemoryPressureNotification(isolate: *mut c_void, level: u8);
    }
    unsafe extern "C" fn on_gc(
        _: v8::UnsafeRawIsolatePtr,
        _: v8::GCType,
        _: v8::GCCallbackFlags,
        data: *mut c_void,
    ) {
        let sender = unsafe { &*data.cast::<mpsc::Sender<()>>() };
        let _ = sender.send(());
    }

    crate::ensure_v8_for_test();
    let (gc_signal, collected) = mpsc::channel::<()>();
    let mut source = page_source(1);
    let heap_limit = 32 * 1024 * 1024;
    let (mut holder, bindings) = RendererIsolateHolder::new_holder(
        V8ForegroundTaskWake::page(source.sender()).unwrap(),
        None,
        v8::CreateParams::default().heap_limits(0, heap_limit),
    )
    .unwrap();
    let isolate_address = with_entered_owned_isolate(&mut holder.isolate, |isolate| {
        isolate.add_gc_epilogue_callback(
            on_gc,
            std::ptr::from_ref(&gc_signal).cast_mut().cast(),
            v8::GCType::kGCTypeAll,
        );
        let ptr: *mut c_void = unsafe { std::mem::transmute(isolate.as_raw_isolate_ptr()) };
        ptr.expose_provenance()
    });
    let stream = ClassicScriptStream::try_new().unwrap();
    let owner = holder._platform_registration.work_notifier().unwrap();
    let (posted, pressure_requested) = tokio::sync::oneshot::channel();
    let was_collected = Arc::new(AtomicBool::new(false));
    let worker_observed_gc = was_collected.clone();
    let task = with_entered_owned_isolate(&mut holder.isolate, |isolate| {
        ClassicScriptStreamTask::try_start_with(isolate, &stream, owner, move |script| {
            unsafe {
                script.run();
                v8__Isolate__MemoryPressureNotification(
                    std::ptr::with_exposed_provenance_mut(isolate_address),
                    v8::MemoryPressureLevel::Critical as u8,
                );
            }
            let _ = posted.send(());
            worker_observed_gc.store(
                collected.recv_timeout(Duration::from_secs(5)).is_ok(),
                Ordering::Release,
            );
        })
    })
    .unwrap();
    holder.script_streams.push(task);
    stream.push(b"const answer = 40 + 2;");
    stream.finish();
    tokio::time::timeout(Duration::from_secs(5), async {
        pressure_requested.await.unwrap();
        while !source.has_ready_task() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!holder.script_streams[0].is_finished());
    source.clear();
    drop(bindings);
    drop(holder);
    assert!(was_collected.load(Ordering::Acquire));
}
