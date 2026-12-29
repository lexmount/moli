use super::*;

#[test]
fn dynamic_import_invalid_attribute_key_rejects_with_type_error() {
    let mut vm = new_storage_test_vm("https://dynamic-import-attributes.test/page.html");

    vm.exec(
        r#"
        globalThis.__invalidDynamicImportAttribute = "pending";
        import("data:text/javascript,export%20default%201", { with: { foo: "bar" } })
          .then(() => {
            globalThis.__invalidDynamicImportAttribute = "unexpected";
          }, (error) => {
            globalThis.__invalidDynamicImportAttribute = JSON.stringify({
              name: error && error.name,
              type: error instanceof TypeError,
              message: String(error && error.message),
            });
          });
        "#,
        None,
    )
    .expect("dynamic import rejection setup should run");

    assert_eq!(
        vm.eval("globalThis.__invalidDynamicImportAttribute")
            .expect("dynamic import rejection should be observable"),
        r#"{"name":"TypeError","type":true,"message":"Invalid attribute key \"foo\"."}"#
    );
}
#[test]
fn string_timer_dynamic_import_keeps_captured_incumbent_script_base_url() {
    let mut vm = new_storage_test_vm("https://dynamic-import-timer.test/page/index.html");
    let script_url =
        Url::parse("https://dynamic-import-timer.test/scripts/nested/entry.js").unwrap();

    vm.exec(
        r#"setTimeout("import('../dependency.js')", 0);"#,
        Some(&script_url),
    )
    .expect("external script should queue a string timer");
    vm.exec(
        r#"
        const html = document.createElement('html');
        const head = document.createElement('head');
        html.append(head);
        document.append(html);
        const base = document.createElement('base');
        base.href = 'https://changed.example.test/assets/';
        head.append(base);
        "#,
        None,
    )
    .expect("document base mutation should run before the timer");
    assert!(matches!(
        vm.run_next_timeout_for_test()
            .expect("string timer should run"),
        crate::host::HostTimeoutRunResult::Consumed
    ));

    let request = vm
        .document_runtime
        .take_next_native_dynamic_module_import()
        .expect("timer source should queue a dynamic import")
        .into_dynamic_import_request();
    assert_eq!(request.specifier(), "../dependency.js");
    assert_eq!(request.base_url(), &script_url);
}
#[test]
fn reflected_event_handler_dynamic_import_uses_document_base_url() {
    let mut vm = new_storage_test_vm("https://dynamic-import-handler.test/page/index.html");
    let script_url =
        Url::parse("https://dynamic-import-handler.test/scripts/nested/entry.js").unwrap();

    vm.exec(
        r#"
const html = document.createElement('html');
const head = document.createElement('head');
const body = document.createElement('body');
html.append(head, body);
document.appendChild(html);
const base = document.createElement('base');
base.href = '../assets/';
head.appendChild(base);
const target = document.createElement('div');
target.setAttribute('onclick', "import('./dependency.js')");
body.appendChild(target);
target.onclick();
"#,
        Some(&script_url),
    )
    .expect("external script should invoke the reflected event handler");

    let request = vm
        .document_runtime
        .take_next_native_dynamic_module_import()
        .expect("event handler source should queue a dynamic import")
        .into_dynamic_import_request();
    assert_eq!(request.specifier(), "./dependency.js");
    assert_eq!(
        request.base_url().as_str(),
        "https://dynamic-import-handler.test/assets/"
    );
}
#[test]
fn script_turn_watchdog_terminates_runaway_script_and_recovers_isolate() {
    let _watchdog_timeout =
        crate::v8_execution_watchdog::V8ExecutionWatchdog::override_timeout_for_test(
            crate::v8_execution_watchdog::V8ExecutionWatchdogKind::ScriptTurn,
            std::time::Duration::from_millis(500),
        );
    let mut vm = new_parsed_test_vm("https://example.test/", "<!doctype html><body></body>");
    let started = Instant::now();
    let error = vm
        .exec("for (;;) {}", None)
        .expect_err("runaway script should be terminated");

    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "script watchdog should terminate the turn promptly"
    );
    assert!(
        error.to_string().contains("script execution exceeded"),
        "unexpected watchdog error: {error}"
    );
    assert_eq!(
        vm.eval("String(1 + 1)")
            .expect("isolate should remain usable after termination"),
        "2"
    );
}
// Inspect the plain test array without evaluating a new script in a
// permanently stopped Window. Peer execution is covered by page_target_tests.
fn closed_page_effects(vm: &mut ScriptVm) -> Vec<String> {
    vm.with_current_main_world_scope(|scope, _| {
        assert!(moli_v8_util::js::is_stopping(scope));
        let global = scope.get_current_context().global(scope);
        let key = v8::String::new(scope, "effects").unwrap();
        let effects =
            v8::Local::<v8::Array>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
        Ok((0..effects.length())
            .map(|index| {
                effects
                    .get_index(scope, index)
                    .unwrap()
                    .to_rust_string_lossy(scope)
            })
            .collect())
    })
    .unwrap()
    .unwrap()
}

#[test]
fn page_close_during_callback_lookup_skips_event_reporting_and_recovers_isolate() {
    let mut vm = new_parsed_test_vm("https://example.test/", "<!doctype html><body></body>");
    let target = vm.devtools_target();
    let closer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(target.close("test closes a page inside an event listener getter"));
    });
    let started = Instant::now();
    vm.exec(
        r#"
        globalThis.effects = [];
        window.onerror = () => effects.push("reported");
        const target = new EventTarget();
        target.addEventListener("test", { get handleEvent() { for (;;) {} } });
        target.addEventListener("test", () => effects.push("next listener"));
        target.dispatchEvent(new Event("test"));
        effects.push("continued");
    "#,
        None,
    )
    .expect("page close must not become a callback error");
    closer.join().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    assert!(closed_page_effects(&mut vm).is_empty());
}

#[test]
fn page_close_during_writable_controller_setup_skips_start_and_recovers_isolate() {
    let mut vm = new_parsed_test_vm("https://example.test/", "<!doctype html><body></body>");
    let target = vm.devtools_target();
    let closer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(target.close("close during WritableStream controller signal lookup"));
    });
    let started = Instant::now();
    vm.exec(
        r#"
        globalThis.effects = [];
        globalThis.AbortController = class {
            get signal() { effects.push("lookup"); for (;;) {} }
        };
        try {
            new WritableStream({ start() { effects.push("start"); } });
        } catch (error) {
            effects.push("caught");
        }
        effects.push("continued");
    "#,
        None,
    )
    .unwrap();
    closer.join().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    assert_eq!(closed_page_effects(&mut vm), ["lookup"]);
}

#[test]
fn microtask_checkpoint_watchdog_terminates_runaway_queue_and_recovers_isolate() {
    let _watchdog_timeout =
        crate::v8_execution_watchdog::V8ExecutionWatchdog::override_timeout_for_test(
            crate::v8_execution_watchdog::V8ExecutionWatchdogKind::ScriptTurn,
            std::time::Duration::from_millis(500),
        );
    let mut vm = new_parsed_test_vm("https://example.test/", "<!doctype html><body></body>");
    let started = Instant::now();
    let error = vm
        .exec(
            "Promise.resolve().then(function loop() { queueMicrotask(loop); });",
            None,
        )
        .expect_err("runaway microtask checkpoint should be terminated");

    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "microtask watchdog should terminate the checkpoint promptly"
    );
    assert!(
        error.to_string().contains("microtask checkpoint exceeded"),
        "unexpected watchdog error: {error}"
    );
    assert_eq!(
        vm.eval("String(2 + 2)")
            .expect("isolate should remain usable after microtask termination"),
        "4"
    );
}
const RUNAWAY_STREAM_LOOPS: [&str; 2] = [
    // The stop interrupts the native attachment of the pull reaction.
    "(function () {
       const reader = new ReadableStream({ pull(c) { c.enqueue(1); return Promise.resolve(); } }).getReader();
       (async function () { for (;;) await reader.read(); })();
     })();",
    // Exercise pull, construction and promise adoption on successive streams.
    // A catchable error would incorrectly let this loop keep going.
    "(async function () {
       for (;;) {
         try {
           const reader = new ReadableStream({ pull(c) { c.enqueue(1); return Promise.resolve(); } }).getReader();
           for (let i = 0; i < 100; i++) await reader.read();
         } catch (error) {}
       }
     })();",
];

fn assert_stream_loop_terminated(
    vm: &mut StandaloneScriptVmHarness,
    source: &str,
    expected_error: &str,
    stop: &str,
) {
    let started = Instant::now();
    let error = vm
        .exec(source, None)
        .expect_err("a stopped turn must not complete");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "{stop} should terminate the stream loop promptly"
    );
    assert!(
        error.to_string().contains(expected_error),
        "unexpected {stop} error: {error}"
    );
}
#[test]
fn microtask_checkpoint_watchdog_terminates_runaway_stream_loops_and_recovers_isolate() {
    let _watchdog_timeout =
        crate::v8_execution_watchdog::V8ExecutionWatchdog::override_timeout_for_test(
            crate::v8_execution_watchdog::V8ExecutionWatchdogKind::ScriptTurn,
            std::time::Duration::from_millis(200),
        );
    let mut vm = new_parsed_test_vm("https://example.test/", "<!doctype html><body></body>");
    // Repeating lets each expiry interrupt a different point of the native
    // Streams algorithms that back the loops.
    for _ in 0..4 {
        for source in RUNAWAY_STREAM_LOOPS {
            assert_stream_loop_terminated(
                &mut vm,
                source,
                "microtask checkpoint exceeded",
                "microtask watchdog",
            );
        }
    }
    assert_eq!(
        vm.eval("String(2 + 2)")
            .expect("isolate should remain usable after terminated stream loops"),
        "4"
    );
}
#[test]
fn page_close_terminates_runaway_stream_loops_and_leaves_isolate_usable() {
    for (index, source) in RUNAWAY_STREAM_LOOPS.into_iter().enumerate() {
        let mut vm = new_parsed_test_vm("https://example.test/", "<!doctype html><body></body>");
        let target = vm.devtools_target();
        let closer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20 + 10 * index as u64));
            assert!(target.close("test closes a Page that is busy with Streams"));
        });
        // A terminated turn is not a script error, so `exec` reports success.
        let started = Instant::now();
        vm.exec(source, None)
            .expect("closing the Page must end its stream loop without a script error");
        closer.join().unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "page close should terminate the stream loop promptly"
        );
        vm.with_current_main_world_scope(|scope, _| {
            assert!(!scope.is_execution_terminating());
            assert!(moli_v8_util::js::is_stopping(scope));
            Ok(())
        })
        .unwrap()
        .unwrap();
    }
}
#[cfg(feature = "devtools")]
#[test]
fn runtime_await_promise_sync_result_survives_queued_allocation_gc() {
    let mut vm = new_parsed_test_vm(
        "https://runtime-await-promise-queued-gc.test/",
        "<!doctype html><body></body>",
    );

    // This callback is installed only in this test realm. It makes the race
    // deterministic: the page microtask runs after Inspector has converted the
    // synchronous string to an awaitable promise, but before Inspector's
    // reaction publishes the Runtime.evaluate response.
    let context_ptr: *const v8::Global<v8::Context> = &vm.current_main_world().unwrap().context;
    vm.renderer_document_isolate
        .clone()
        .with_entered_renderer_document_isolate(|isolate| {
            let scope = std::pin::pin!(v8::HandleScope::new(isolate));
            let scope = &mut scope.init();
            let context = unsafe { v8::Local::new(scope, &*context_ptr) };
            let scope = &mut v8::ContextScope::new(scope, context);
            let callback = v8::Function::new(scope, force_gc_and_report_inspector_policy_for_test)
                .expect("test GC callback");
            let key = v8::String::new(scope, "__moliForceGcAndReportInspectorPolicyForTest")
                .expect("test GC callback key");
            assert!(
                context
                    .global(scope)
                    .set(scope, key.into(), callback.into())
                    == Some(true),
                "test GC callback should install"
            );
            Ok(())
        })
        .expect("test GC callback should install in the page realm");

    let messages = vm
        .dispatch_inspector_protocol_message(
            &serde_json::json!({
                "id": 91,
                "method": "Runtime.evaluate",
                "params": {
                    "expression": r#"(() => {
                        queueMicrotask(() => {
                            const values = [];
                            for (let index = 0; index < 5000; index += 1) {
                                values.push({ index, text: "x".repeat(128) });
                            }
                            globalThis.__queuedAllocationCount = values.length;
                            globalThis.__inspectorPolicyWasScoped =
                                __moliForceGcAndReportInspectorPolicyForTest();
                        });
                        return "sync-result";
                    })()"#,
                    "awaitPromise": true,
                    "returnByValue": true,
                }
            })
            .to_string(),
        )
        .expect("Runtime.evaluate dispatch");
    let response = messages
        .iter()
        .find(|message| message["id"] == serde_json::json!(91))
        .unwrap_or_else(|| panic!("Runtime.evaluate response missing: {messages:#?}"));
    assert!(
        response.get("error").is_none(),
        "a synchronous awaitPromise result must remain reachable through the Inspector checkpoint: {response:#?}"
    );
    assert_eq!(
        response["result"]["result"]["value"],
        serde_json::json!("sync-result")
    );
    assert_eq!(
        vm.eval("String(globalThis.__queuedAllocationCount)")
            .expect("queued allocation marker"),
        "5000",
        "the page microtask must run in the Runtime command checkpoint"
    );
    assert_eq!(
        vm.eval("String(globalThis.__inspectorPolicyWasScoped)")
            .expect("Inspector policy marker"),
        "true",
        "the queued page microtask must run inside Inspector's scoped checkpoint"
    );
    vm.renderer_document_isolate
        .clone()
        .with_entered_renderer_document_isolate(|isolate| {
            assert_eq!(
                isolate.get_microtasks_policy(),
                v8::MicrotasksPolicy::Explicit,
                "the document isolate must leave the Runtime dispatch with its owner policy restored"
            );
            Ok(())
        })
        .expect("inspect restored microtasks policy");

    let messages = vm
        .dispatch_inspector_protocol_message(
            &serde_json::json!({
                "id": 92,
                "method": "Runtime.evaluate",
                "params": {
                    "expression": "__moliForceGcAndReportInspectorPolicyForTest()",
                    "returnByValue": true,
                }
            })
            .to_string(),
        )
        .expect("non-await Runtime.evaluate dispatch");
    let response = messages
        .iter()
        .find(|message| message["id"] == serde_json::json!(92))
        .unwrap_or_else(|| panic!("non-await Runtime.evaluate response missing: {messages:#?}"));
    assert_eq!(
        response["result"]["result"]["value"],
        serde_json::json!(true),
        "non-await Inspector commands must use the same scoped dispatch boundary"
    );
    vm.renderer_document_isolate
        .clone()
        .with_entered_renderer_document_isolate(|isolate| {
            assert_eq!(
                isolate.get_microtasks_policy(),
                v8::MicrotasksPolicy::Explicit,
                "a non-await Inspector command must restore the document owner policy"
            );
            Ok(())
        })
        .expect("inspect policy after non-await command");
}
#[tokio::test]
async fn timer_callback_watchdog_terminates_runaway_timer_and_recovers_isolate() {
    let _watchdog_timeout =
        crate::v8_execution_watchdog::V8ExecutionWatchdog::override_timeout_for_test(
            crate::v8_execution_watchdog::V8ExecutionWatchdogKind::TimerCallback,
            std::time::Duration::from_millis(500),
        );
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_test_vm("https://example.test/", "<!doctype html><body></body>");
    vm.exec(
        "setTimeout(() => { for (;;) {} }, 0); window.__afterTimer = 1;",
        None,
    )
    .expect("timer setup should run");

    let started = Instant::now();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("runaway timer should be reported without poisoning the isolate");

    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "timer watchdog should terminate the callback promptly"
    );
    assert_eq!(
        vm.eval("String(window.__afterTimer + 1)")
            .expect("isolate should remain usable after timer termination"),
        "2"
    );
}

#[tokio::test]
async fn dynamic_import_validation_rejects_before_the_next_task_in_each_window() {
    let mut vm = new_storage_test_vm("https://dynamic-import-attributes.test/page.html");
    vm.eval(
        r#"
        const child = document.createElement('iframe');
        child.srcdoc = '<body>ready';
        (document.body || document.documentElement || document).appendChild(child);
        "#,
    )
    .unwrap();
    run_child_navigation_commit_and_host_load_for_test(&mut vm, "dynamic import child").await;
    vm.exec(
        r#"
        function probe() {
          const results = [];
          let synchronous = true;
          for (const request of [
            import("https://dynamic-import-attributes.test/dep.js", { with: { type: "unsupported" } }),
            import("unmapped")
          ]) {
            request.catch(error => results.push(
              !synchronous && error instanceof TypeError && /module (type|specifier)/.test(error.message)
            ));
          }
          synchronous = false;
          return results;
        }
        globalThis.results = [probe(), child.contentWindow.eval('(' + probe + ')()')];
        "#,
        None,
    )
    .unwrap();
    // Only the script's microtask checkpoint has run. Neither Window should
    // have to run a fetch or graph task to reject either import.
    assert_eq!(
        vm.eval("JSON.stringify(results)").unwrap(),
        "[[true,true],[true,true]]"
    );
    assert!(
        vm.document_runtime
            .take_next_native_dynamic_module_import()
            .is_none()
    );
}

#[test]
fn lifecycle_timeout_stops_the_batch_before_consuming_the_next_once_listener() {
    let _timeout = crate::v8_execution_watchdog::V8ExecutionWatchdog::override_timeout_for_test(
        crate::v8_execution_watchdog::V8ExecutionWatchdogKind::LifecycleEvent,
        std::time::Duration::from_millis(150),
    );
    let mut vm = new_parsed_test_vm("https://example.test/", "<!doctype html><body>");
    vm.exec(
        r#"
        globalThis.calls = [];
        document.addEventListener("DOMContentLoaded", () => {
            calls.push("first");
            const end = Date.now() + 3000;
            while (Date.now() < end) {}
        }, {once:true});
        document.addEventListener("DOMContentLoaded", () => calls.push("second"), {once:true});
    "#,
        None,
    )
    .unwrap();
    let error = vm
        .dispatch_document_lifecycle_event_body("DOMContentLoaded")
        .unwrap_err();
    assert!(error.to_string().contains("exceeded"), "{error}");
    assert_eq!(vm.eval("calls.join()").unwrap(), "first");
    assert_eq!(
        vm.eval("document.dispatchEvent(new Event('DOMContentLoaded')); calls.join()")
            .unwrap(),
        "first,second"
    );
}

#[test]
fn window_load_and_pageshow_observe_the_lifecycle_timeout() {
    use crate::v8_execution_watchdog::{V8ExecutionWatchdog, V8ExecutionWatchdogKind};
    let _timeout = V8ExecutionWatchdog::override_timeout_for_test(
        V8ExecutionWatchdogKind::LifecycleEvent,
        std::time::Duration::from_millis(150),
    );
    let mut vm = new_parsed_test_vm("https://example.test/", "<!doctype html><body>");
    vm.exec(
        r#"
        globalThis.calls = [];
        for (const name of ['load', 'pageshow']) {
            window.addEventListener(name, () => {
                calls.push(name);
                const end = Date.now() + 3000;
                while (Date.now() < end) {}
            }, {once:true});
            window.addEventListener(name, () => calls.push('late'), {once:true});
        }
    "#,
        None,
    )
    .unwrap();
    assert!(
        vm.dispatch_window_load_event_body()
            .unwrap_err()
            .to_string()
            .contains("exceeded")
    );
    assert!(
        vm.dispatch_window_pageshow_event_body()
            .unwrap_err()
            .to_string()
            .contains("exceeded")
    );
    assert_eq!(vm.eval("calls.join()").unwrap(), "load,pageshow");
}
