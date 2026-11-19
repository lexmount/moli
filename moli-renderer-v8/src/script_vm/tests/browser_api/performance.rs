use super::*;

const CLOCK_TEST_URL: &str = "https://realm-clock.test/";

fn clock_vm_with_iframe(
    loader: &ResourceRequestClient,
    isolated: bool,
) -> StandaloneScriptVmHarness {
    let url = Url::parse(CLOCK_TEST_URL).unwrap();
    let mut vm = new_storage_test_vm_with_loader(url.as_str(), loader);
    configure_clock_test_window(&mut vm, &url, isolated);
    vm.exec(
        r#"
        globalThis.frame = document.createElement('iframe');
        (document.body || document.documentElement || document).appendChild(frame);
        "#,
        None,
    )
    .unwrap();
    // The initial about:blank Document inherits the creator's policy.
    materialize_single_child_default_realm_for_test(&mut vm, "Clock iframe");
    vm
}

fn configure_clock_test_window(vm: &mut ScriptVm, url: &Url, isolated: bool) {
    if isolated {
        vm.exec("globalThis.initialPerformance = performance;", None)
            .unwrap();
        vm.set_main_navigation_policy_container(
            crate::document_runtime::DocumentPolicyContainer::from_navigation_response_headers(
                &[
                    ("cross-origin-opener-policy".into(), b"same-origin".to_vec()),
                    (
                        "cross-origin-embedder-policy".into(),
                        b"require-corp".to_vec(),
                    ),
                ],
                url,
            ),
        );
        assert_eq!(
            vm.eval("initialPerformance === performance").unwrap(),
            "true"
        );
    }
}

fn assert_realm_clock(vm: &mut ScriptVm, realm: &str, isolated: bool) {
    let probe = include_str!("../../../../tests/fixtures/realm-clock.js");
    let result = vm
        .eval(&format!("JSON.stringify(({probe})({realm}))"))
        .unwrap();
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    let expected = serde_json::json!({
        "isolated": isolated, "now": true, "events": true, "eventTimeline": true, "origin": true,
    });
    assert_eq!(result, expected, "{realm}, isolated: {isolated}");
}

#[tokio::test]
async fn realm_clock_precision_reaches_window_and_iframe_events() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for isolated in [false, true] {
        let mut vm = clock_vm_with_iframe(&loader, isolated);
        assert_realm_clock(&mut vm, "window", isolated);
        assert_realm_clock(&mut vm, "frame.contentWindow", isolated);
    }
}

#[tokio::test]
async fn removed_iframe_keeps_its_realm_clock() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for isolated in [false, true] {
        let mut vm = clock_vm_with_iframe(&loader, isolated);
        vm.exec(
            r#"
            const child = frame.contentWindow;
            const initial = child.performance;
            const mark = initial.mark('before-removal');
            frame.remove();
            "#,
            None,
        )
        .unwrap();
        assert!(vm.live_child_default_runtime_realm_inventory().is_empty());
        assert_eq!(
            vm.eval(
                r#"child.closed && child.performance === initial &&
                   child.performance.getEntriesByName('before-removal')[0] === mark &&
                   Object.getOwnPropertyDescriptor(window, 'crossOriginIsolated').get.call(child)
                       === child.crossOriginIsolated"#,
            )
            .unwrap(),
            "true"
        );
        assert_realm_clock(&mut vm, "child", isolated);
    }
}

#[test]
fn registered_performance_clocks_share_their_origin_and_json_subobjects() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        globalThis.api = performance;
        void (globalThis.clockView = new Proxy(api, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["clockView"]);
    let result = vm.eval(r###"(() => {
        if (clockView.timeOrigin !== api.timeOrigin || !Number.isFinite(clockView.timeOrigin)) return 'origin';
        const before = api.now();
        const now = clockView.now();
        if (!Number.isFinite(now) || now < before || now > api.now()) return 'now';
        const snapshot = clockView.toJSON();
        if (snapshot.timeOrigin !== api.timeOrigin) return 'json';
        if (snapshot.timing !== api.timing || snapshot.navigation !== api.navigation) return 'objects';
        const get = Object.getOwnPropertyDescriptor(Performance.prototype, 'timeOrigin').get;
        try { get.call({}); return 'receiver'; } catch (e) { if (!(e instanceof TypeError)) throw e; }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn closed_lightweight_popup_keeps_its_isolation_capability() {
    let url = Url::parse(CLOCK_TEST_URL).unwrap();
    for isolated in [false, true] {
        let mut vm = new_storage_test_vm(url.as_str());
        configure_clock_test_window(&mut vm, &url, isolated);
        let result = vm
            .eval(
                r#"
                const popup = open('about:blank', '_blank');
                const getter = Object.getOwnPropertyDescriptor(window, 'crossOriginIsolated').get;
                const read = () => [popup.closed, popup.crossOriginIsolated, getter.call(popup)];
                const before = read();
                popup.close();
                const after = read();
                popup.close();
                JSON.stringify([before, after, read()])
                "#,
            )
            .unwrap();
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(
            result,
            serde_json::json!([
                [false, isolated, isolated],
                [true, isolated, isolated],
                [true, isolated, isolated],
            ])
        );
    }
}

#[tokio::test]
async fn pending_iframe_srcdoc_keeps_the_committed_performance() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = clock_vm_with_iframe(&loader, true);

    let pending = vm
        .eval(
            r#"
            (() => {
                const child = frame.contentWindow;
                const initialDocument = child.document;
                const initial = child.performance;
                const origin = initial.timeOrigin;
                const mark = initial.mark('before-srcdoc');
                const before = initial.now();
                frame.srcdoc = '<p>committed</p>';
                const pending = child.performance;
                return JSON.stringify({
                    sameDocument: child.document === initialDocument,
                    isolated: child.crossOriginIsolated,
                    samePerformance: pending === initial,
                    sameOrigin: pending.timeOrigin === origin,
                    sameMark: pending.getEntriesByName('before-srcdoc')[0] === mark,
                    sameTimeline: pending.now() >= before
                });
            })()
            "#,
        )
        .unwrap();
    assert_eq!(
        pending,
        r#"{"sameDocument":true,"isolated":true,"samePerformance":true,"sameOrigin":true,"sameMark":true,"sameTimeline":true}"#,
    );
    assert!(vm.has_pending_child_navigation_commit_for_test());
    run_child_navigation_commit_and_host_load_for_test(&mut vm, "isolated clock iframe").await;
    assert_eq!(
        vm.eval("frame.contentDocument.URL").unwrap(),
        "about:srcdoc"
    );
}

#[tokio::test]
async fn realm_clock_projects_navigation_resource_frame_and_idle_timing() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let url = Url::parse(CLOCK_TEST_URL).unwrap();
    for isolated in [false, true] {
        let mut vm = crate::runtime::PageVmTaskExecutorTestHarness::new(url.clone(), &loader);
        configure_clock_test_window(&mut vm, &url, isolated);
        vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            let clock = moli_webapi::performance::clock::current(scope).expect("Window clock");
            let sample = clock.time_origin_millis() + 10.037;
            crate::context_bootstrap::record_resource_performance_entry(
                scope,
                crate::context_bootstrap::ResourcePerformanceEntry::without_network_result(
                    "https://realm-clock.test/sample",
                    "fetch",
                    Some(sample),
                ),
            );
            Ok(())
        })
        .unwrap();
        vm.exec(
            r#"
            const ticks = crossOriginIsolated ? 200 : 10;
            const onGrid = (value, scale) =>
                Math.abs(value * scale - Math.round(value * scale)) < 1e-7;
            globalThis.frameOnClock = false;
            globalThis.idleOnClock = false;
            requestAnimationFrame(timestamp => {
                frameOnClock = timestamp >= 0 && timestamp <= performance.now() + 20 &&
                    onGrid(timestamp, ticks);
            });
            requestIdleCallback(deadline => {
                const samples = Array.from({length: 512}, () => deadline.timeRemaining());
                idleOnClock = samples.some(value => value > 0) &&
                    samples.every(value => value >= 0 && value <= 50 && onGrid(value, ticks)) &&
                    samples.some(value => !onGrid(value, 10)) === crossOriginIsolated;
            });
            "#,
            None,
        )
        .unwrap();
        vm.dispatch_document_lifecycle_event("DOMContentLoaded")
            .unwrap();
        vm.dispatch_window_load_event().unwrap();
        assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        let result = vm
            .eval(
                r#"
                const navigation = performance.getEntriesByType("navigation")[0];
                JSON.stringify({
                    resource: performance.getEntriesByName("https://realm-clock.test/sample")[0].startTime,
                    navigationOnClock: navigation.loadEventEnd > 0 &&
                        [navigation.domInteractive, navigation.domContentLoadedEventEnd,
                         navigation.loadEventStart, navigation.loadEventEnd, navigation.duration]
                            .every(value => onGrid(value, ticks)),
                    frameOnClock, idleOnClock
                })
                "#,
            )
            .unwrap();
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        let expected_resource = if isolated { 10.035 } else { 10.0 };
        assert_eq!(
            result["resource"].as_f64(),
            Some(expected_resource),
            "isolated: {isolated}, {result}",
        );
        for check in ["navigationOnClock", "frameOnClock", "idleOnClock"] {
            assert_eq!(result[check], true, "isolated: {isolated}, {result}");
        }
    }
}

#[test]
fn performance_resource_times_share_the_public_origin_clock_buckets() {
    for materialize in [false, true] {
        for (origin, exposed_origin) in [(1000.09, 1000.0), (1200.01, 1200.0)] {
            let mut vm = new_storage_test_vm("https://shared-performance-clock.test/");
            if materialize {
                vm.eval("performance").unwrap();
            }
            vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host| {
                let window = scope.get_current_context().global(scope);
                crate::context_bootstrap::bind_window_performance_seed(
                    scope, window, "navigate", origin,
                )?;
                let mut entry =
                    crate::context_bootstrap::ResourcePerformanceEntry::without_network_result(
                        "https://shared-performance-clock.test/resource",
                        "fetch",
                        Some(10000.199),
                    );
                entry.set_response_end_monotonic_millis(10000.201);
                crate::context_bootstrap::record_resource_performance_entry(scope, entry);
                Ok(())
            })
            .unwrap();
            let result = vm.eval(r#"
                (() => {
                  const entry = performance.getEntriesByName('https://shared-performance-clock.test/resource')[0];
                  return JSON.stringify({
                    origin: performance.timeOrigin,
                    jsonOrigin: performance.toJSON().timeOrigin,
                    start: performance.timeOrigin + entry.startTime,
                    end: performance.timeOrigin + entry.responseEnd,
                    jsonStart: performance.timeOrigin + entry.toJSON().startTime
                  });
                })()
            "#).unwrap();
            let result: serde_json::Value = serde_json::from_str(&result).unwrap();
            assert_eq!(result["origin"].as_f64(), Some(exposed_origin));
            assert_eq!(result["jsonOrigin"].as_f64(), Some(exposed_origin));
            assert_eq!(result["start"].as_f64(), Some(10000.1));
            assert_eq!(result["end"].as_f64(), Some(10000.2));
            assert_eq!(result["jsonStart"].as_f64(), Some(10000.1));
        }
    }
}

fn record_resource_from_javascript_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue<'_, v8::Value>,
) {
    let name = args.get(0).to_rust_string_lossy(scope);
    crate::context_bootstrap::record_resource_performance_entry(
        scope,
        crate::context_bootstrap::ResourcePerformanceEntry::without_network_result(
            name,
            "xmlhttprequest",
            None,
        ),
    );
    rv.set_undefined();
}

fn install_test_resource_recorder(vm: &mut ScriptVm) {
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _runtime_ptr| {
        let global = scope.get_current_context().global(scope);
        let function = v8::Function::builder(record_resource_from_javascript_callback)
            .build(scope)
            .ok_or_else(|| anyhow::anyhow!("failed to create resource timing test recorder"))?;
        let _ = global.define_own_property(
            scope,
            crate::util::v8str(scope, "__recordResourceTiming").into(),
            function.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
        Ok(())
    })
    .expect("resource timing test recorder should install");
}

fn record_failed_script_resource(vm: &mut ScriptVm, document_url: &Url, resource_index: usize) {
    let request_url = document_url
        .join(&format!("resource-{resource_index}.js"))
        .expect("resource URL");
    let result: std::result::Result<crate::types::NavigationResponse, String> =
        Err("synthetic resource failure".to_owned());
    vm.record_script_resource_timing(document_url.clone(), request_url, &result);
}

#[test]
fn registered_legacy_performance_objects_preserve_native_timing_fields() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        globalThis.timing = performance.timing;
        globalThis.nav = performance.navigation;
        globalThis.timingView = new Proxy(timing, {});
        void (globalThis.navView = new Proxy(nav, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["timingView", "navView"]);
    let result = vm.eval(r###"(() => {
        const expected = timing.toJSON();
        if (timingView.navigationStart !== timing.navigationStart || timingView.fetchStart !== timing.fetchStart) return 'clock';
        if (navView.type !== nav.type || navView.redirectCount !== nav.redirectCount) return 'navigation';
        Object.defineProperty(timing, 'navigationStart', {value: -42});
        if (JSON.stringify(timingView.toJSON()) !== JSON.stringify(expected)) return 'timing';
        if (JSON.stringify(navView.toJSON()) !== JSON.stringify(nav.toJSON())) return 'json';
        try { PerformanceTiming.prototype.toJSON.call(navView); return 'brand'; }
        catch (e) { if (!(e instanceof TypeError)) throw e; }
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn resource_timing_extended_metadata_has_native_getters_and_default_json() {
    let mut vm = new_storage_test_vm("https://resource-metadata.test/");
    install_test_resource_recorder(&mut vm);
    let result = vm.eval(r#"
        __recordResourceTiming('https://resource-metadata.test/failure');
        const entry = performance.getEntriesByType('resource')[0];
        const names = ['deliveryType', 'finalResponseHeadersStart', 'firstInterimResponseStart',
          'workerRouterEvaluationStart', 'workerCacheLookupStart',
          'workerMatchedRouterSource', 'workerFinalRouterSource', 'contentEncoding'];
        const expected = ['', 0, 0, 0, 0, '', '', ''];
        const proto = PerformanceResourceTiming.prototype;
        const json = entry.toJSON();
        let proxyTraps = 0;
        const proxy = new Proxy(entry, {get() {proxyTraps++; throw Error('author trap');}});
        const getters = names.every((name, i) => {
          const d = Object.getOwnPropertyDescriptor(proto, name);
          if (!d || !d.enumerable || !d.configurable || d.set !== undefined ||
              d.get.name !== 'get ' + name || d.get.length !== 0 || entry[name] !== expected[i]) return false;
          for (const invalid of [{}, proxy, Object.create(entry)]) {
            try {d.get.call(invalid); return false;} catch (error) {if (!(error instanceof TypeError)) return false;}
          }
          return Object.hasOwn(json, name) && json[name] === expected[i];
        });
        let authorGetter = 0;
        Object.defineProperty(entry, 'contentEncoding', {get() {authorGetter++; throw Error('public getter');}});
        const snapshot = PerformanceResourceTiming.prototype.toJSON.call(entry);
        JSON.stringify({getters, proxyTraps, authorGetter, nativeSnapshot: snapshot.contentEncoding === ''});
    "#).expect("extended Resource Timing metadata probe");
    assert_eq!(
        result,
        r#"{"getters":true,"proxyTraps":0,"authorGetter":0,"nativeSnapshot":true}"#
    );
}

#[test]
fn resource_timing_ignores_non_http_resources() {
    let mut vm = new_storage_test_vm("https://resource-scheme.test/");
    install_test_resource_recorder(&mut vm);

    vm.eval(
        r#"
        __recordResourceTiming("data:image/gif;base64,R0lGODlhAQABAIAAAAUEBA==");
        __recordResourceTiming("blob:https://resource-scheme.test/id");
        __recordResourceTiming("https://resource-scheme.test/image.png");
        "#,
    )
    .expect("resource timing scheme records should evaluate");

    assert_eq!(
        vm.eval(
            r#"JSON.stringify(performance.getEntriesByType("resource").map(entry => entry.name))"#
        )
        .expect("resource timing scheme entries should evaluate"),
        r#"["https://resource-scheme.test/image.png"]"#
    );
}

#[test]
fn registered_resource_timing_controls_clear_only_the_original_resource_entries() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let url = Url::parse("https://bindings.test/").unwrap();
    record_failed_script_resource(&mut vm, &url, 1);
    vm.eval(
        r###"
        performance.mark('keep');
        void (globalThis.view = new Proxy(performance, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["view"]);
    let result = vm
        .eval(
            r###"(() => {
        const handler = () => {};
        view.onresourcetimingbufferfull = handler;
        if (performance.onresourcetimingbufferfull !== handler) return 'handler';
        performance.onresourcetimingbufferfull = null;
        if (view.onresourcetimingbufferfull !== null) return 'clear handler';
        if (performance.getEntriesByType('resource').length !== 1) return 'fixture';
        view.setResourceTimingBufferSize(1);
        view.clearResourceTimings();
        if (performance.getEntriesByType('resource').length) return 'resources';
        if (performance.getEntriesByName('keep').length !== 1) return 'mark';
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn resource_timing_default_buffer_is_finite_and_fires_event_handler() {
    let document_url = Url::parse("https://resource-buffer-default.test/").expect("document URL");
    let mut vm = new_storage_test_vm(document_url.as_str());

    vm.eval(
        r#"
        globalThis.__resourceBufferFullCount = 0;
        performance.onresourcetimingbufferfull = event => {
          if (event.isTrusted && event.target === performance) ++__resourceBufferFullCount;
        };
        globalThis.Event = () => { throw Error("used the public Event constructor"); };
        "#,
    )
    .expect("resource buffer event handler should install");

    for index in 0..=250 {
        record_failed_script_resource(&mut vm, &document_url, index);
    }

    assert_eq!(
        vm.eval("performance.getEntriesByType('resource').length")
            .expect("resource entry count should evaluate"),
        "250"
    );
    assert_eq!(
        vm.eval("String(__resourceBufferFullCount)")
            .expect("pre-task event count should evaluate"),
        "0"
    );

    vm.run_next_timeout_for_test()
        .expect("resource buffer-full task should run");

    assert_eq!(
        vm.eval(
            "JSON.stringify({ count: __resourceBufferFullCount, entries: performance.getEntriesByType('resource').length })"
        )
        .expect("post-task resource buffer state should evaluate"),
        r#"{"count":1,"entries":250}"#
    );
}

#[test]
fn resource_timing_overflow_uses_secondary_buffer_and_ordered_event_handlers() {
    let document_url = Url::parse("https://resource-buffer-overflow.test/").expect("document URL");
    let mut vm = new_storage_test_vm(document_url.as_str());

    let surface = vm
        .eval(
            r#"
            (() => {
              globalThis.__resourceBufferEvents = [];
              globalThis.__resourceObserver = new PerformanceObserver(() => {});
              __resourceObserver.observe({ type: "resource" });
              performance.mark("keep-mark");
              performance.clearResourceTimings();
              performance.setResourceTimingBufferSize(1);
              performance.addEventListener("resourcetimingbufferfull", event => {
                __resourceBufferEvents.push([
                  "listener",
                  performance.getEntriesByType("resource").length,
                  event.target === performance,
                  event.bubbles,
                  event.cancelable,
                  event.isTrusted
                ].join(":"));
              });
              const handler = event => {
                __resourceBufferEvents.push([
                  "handler",
                  performance.getEntriesByType("resource").length,
                  event.target === performance
                ].join(":"));
                performance.clearResourceTimings();
              };
              performance.onresourcetimingbufferfull = handler;
              const clear = Object.getOwnPropertyDescriptor(
                Performance.prototype,
                "clearResourceTimings"
              );
              const resize = Object.getOwnPropertyDescriptor(
                Performance.prototype,
                "setResourceTimingBufferSize"
              );
              const onfull = Object.getOwnPropertyDescriptor(
                Performance.prototype,
                "onresourcetimingbufferfull"
              );
              return JSON.stringify({
                clear: [clear.value.name, clear.value.length, clear.enumerable].join(":"),
                resize: [resize.value.name, resize.value.length, resize.enumerable].join(":"),
                onfull: [
                  onfull.get.name,
                  onfull.set.name,
                  onfull.enumerable,
                  onfull.configurable
                ].join(":"),
                handlerRoundTrip: performance.onresourcetimingbufferfull === handler
              });
            })()
            "#,
        )
        .expect("resource timing buffer surface should evaluate");
    assert_eq!(
        surface,
        r#"{"clear":"clearResourceTimings:0:true","resize":"setResourceTimingBufferSize:1:true","onfull":"get onresourcetimingbufferfull:set onresourcetimingbufferfull:true:true","handlerRoundTrip":true}"#
    );

    record_failed_script_resource(&mut vm, &document_url, 0);
    record_failed_script_resource(&mut vm, &document_url, 1);

    let before_task = vm
        .eval(
            r#"
            JSON.stringify({
              primary: performance.getEntriesByType("resource").map(entry => entry.name),
              observed: __resourceObserver.takeRecords().map(entry => entry.name),
              events: __resourceBufferEvents,
              marks: performance.getEntriesByName("keep-mark", "mark").length
            })
            "#,
        )
        .expect("pre-task resource timing state should evaluate");
    assert_eq!(
        before_task,
        r#"{"primary":["https://resource-buffer-overflow.test/resource-0.js"],"observed":["https://resource-buffer-overflow.test/resource-0.js","https://resource-buffer-overflow.test/resource-1.js"],"events":[],"marks":1}"#
    );

    vm.run_next_timeout_for_test()
        .expect("resource buffer-full task should run");

    let after_task = vm
        .eval(
            r#"
            JSON.stringify({
              primary: performance.getEntriesByType("resource").map(entry => entry.name),
              events: __resourceBufferEvents,
              marks: performance.getEntriesByName("keep-mark", "mark").length
            })
            "#,
        )
        .expect("post-task resource timing state should evaluate");
    assert_eq!(
        after_task,
        r#"{"primary":["https://resource-buffer-overflow.test/resource-1.js"],"events":["listener:1:true:false:false:true","handler:1:true"],"marks":1}"#
    );
}

#[test]
fn resource_timing_growth_before_pending_task_copies_without_firing() {
    let document_url = Url::parse("https://resource-buffer-growth.test/").expect("document URL");
    let mut vm = new_storage_test_vm(document_url.as_str());

    vm.eval(
        r#"
        globalThis.__resourceBufferFullCount = 0;
        performance.addEventListener(
          "resourcetimingbufferfull",
          () => ++__resourceBufferFullCount
        );
        performance.clearResourceTimings();
        performance.setResourceTimingBufferSize(1);
        "#,
    )
    .expect("resource buffer growth setup should evaluate");

    record_failed_script_resource(&mut vm, &document_url, 0);
    record_failed_script_resource(&mut vm, &document_url, 1);
    assert_eq!(
        vm.eval(
            r#"
            performance.setResourceTimingBufferSize(2);
            String(performance.getEntriesByType("resource").length);
            "#,
        )
        .expect("resource buffer should resize before task"),
        "1"
    );

    vm.run_next_timeout_for_test()
        .expect("pending resource buffer task should run");

    assert_eq!(
        vm.eval(
            r#"
            performance.setResourceTimingBufferSize(1);
            JSON.stringify({
              entries: performance.getEntriesByType("resource").length,
              events: __resourceBufferFullCount
            });
            "#,
        )
        .expect("resource buffer growth result should evaluate"),
        r#"{"entries":2,"events":0}"#
    );
}

#[test]
fn resource_timing_clear_before_pending_task_keeps_secondary_entries() {
    let document_url = Url::parse("https://resource-buffer-clear.test/").expect("document URL");
    let mut vm = new_storage_test_vm(document_url.as_str());

    vm.eval(
        r#"
        globalThis.__resourceBufferFullCount = 0;
        performance.addEventListener(
          "resourcetimingbufferfull",
          () => ++__resourceBufferFullCount
        );
        performance.clearResourceTimings();
        performance.setResourceTimingBufferSize(1);
        "#,
    )
    .expect("resource buffer clear setup should evaluate");

    record_failed_script_resource(&mut vm, &document_url, 0);
    record_failed_script_resource(&mut vm, &document_url, 1);
    record_failed_script_resource(&mut vm, &document_url, 2);
    vm.eval(
        r#"
        performance.clearResourceTimings();
        performance.setResourceTimingBufferSize(3);
        "#,
    )
    .expect("primary resource buffer should clear and resize");
    record_failed_script_resource(&mut vm, &document_url, 3);

    assert_eq!(
        vm.eval("performance.getEntriesByType('resource').length")
            .expect("pre-task resource entry count should evaluate"),
        "0"
    );
    vm.run_next_timeout_for_test()
        .expect("pending resource buffer task should run");

    assert_eq!(
        vm.eval(
            r#"
            JSON.stringify({
              entries: performance.getEntriesByType("resource").map(entry => entry.name),
              events: __resourceBufferFullCount
            })
            "#,
        )
        .expect("post-task cleared resource buffer state should evaluate"),
        r#"{"entries":["https://resource-buffer-clear.test/resource-1.js","https://resource-buffer-clear.test/resource-2.js","https://resource-buffer-clear.test/resource-3.js"],"events":0}"#
    );
}

#[test]
fn resource_timing_added_during_full_event_stays_in_secondary_buffer() {
    let document_url = Url::parse("https://resource-buffer-reentrant.test/").expect("document URL");
    let mut vm = new_storage_test_vm(document_url.as_str());
    install_test_resource_recorder(&mut vm);

    vm.eval(
        r#"
        globalThis.__resourceBufferFullCount = 0;
        performance.clearResourceTimings();
        performance.setResourceTimingBufferSize(1);
        performance.addEventListener("resourcetimingbufferfull", () => {
          ++__resourceBufferFullCount;
          performance.setResourceTimingBufferSize(3);
          __recordResourceTiming(
            "https://resource-buffer-reentrant.test/resource-2.js"
          );
          if (performance.getEntriesByType("resource").length !== 1) {
            throw new Error("secondary entries became visible during the event");
          }
        });
        "#,
    )
    .expect("reentrant resource buffer setup should evaluate");

    record_failed_script_resource(&mut vm, &document_url, 0);
    record_failed_script_resource(&mut vm, &document_url, 1);
    vm.run_next_timeout_for_test()
        .expect("resource buffer-full task should run");

    assert_eq!(
        vm.eval(
            r#"
            JSON.stringify({
              entries: performance.getEntriesByType("resource").map(entry => entry.name),
              events: __resourceBufferFullCount
            })
            "#,
        )
        .expect("reentrant resource buffer result should evaluate"),
        r#"{"entries":["https://resource-buffer-reentrant.test/resource-0.js","https://resource-buffer-reentrant.test/resource-1.js","https://resource-buffer-reentrant.test/resource-2.js"],"events":1}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn resource_timing_dropped_count_survives_recovery_resize_and_clear() {
    let mut vm = new_storage_page_task_executor_test_vm("https://resource-drop-count.test/");
    install_test_resource_recorder(&mut vm);
    vm.eval(
        r#"
        globalThis.__dropReports = [];
        globalThis.__dropObserver = new PerformanceObserver((list, observer, options) => {
          __dropReports.push(Object.hasOwn(options, 'droppedEntriesCount')
            ? options.droppedEntriesCount : 'absent');
        });
        __dropObserver.observe({entryTypes:['resource','resource','mark']});
        performance.setResourceTimingBufferSize(1);
        performance.onresourcetimingbufferfull = () => {
          performance.setResourceTimingBufferSize(3);
          __recordResourceTiming('https://resource-drop-count.test/reentrant');
        };
        __recordResourceTiming('https://resource-drop-count.test/first');
        __recordResourceTiming('https://resource-drop-count.test/overflow');
        "#,
    )
    .unwrap();
    assert_eq!(run_performance_observer_tasks_for_test(&mut vm).await, 1);
    assert_eq!(vm.eval("JSON.stringify(__dropReports)").unwrap(), "[1]");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(run_performance_observer_tasks_for_test(&mut vm).await, 1);
    assert_eq!(
        vm.eval("JSON.stringify([__dropReports,performance.getEntriesByType('resource').length])")
            .unwrap(),
        r#"[[1,"absent"],3]"#
    );
    for script in [
        "__dropObserver.observe({entryTypes:['resource','resource','mark']});performance.mark('after-recovery');",
        "performance.clearResourceTimings();__dropObserver.observe({entryTypes:['resource','mark']});performance.mark('after-clear');",
        "performance.setResourceTimingBufferSize(0);__dropObserver.observe({entryTypes:['resource','mark']});__recordResourceTiming('https://resource-drop-count.test/discard');",
        "__dropObserver.observe({entryTypes:['mark']});performance.mark('marks-only');",
    ] {
        vm.eval(script).unwrap();
        assert_eq!(run_performance_observer_tasks_for_test(&mut vm).await, 1);
    }
    assert_eq!(
        vm.eval("JSON.stringify(__dropReports)").unwrap(),
        r#"[1,"absent",1,1,2,0]"#
    );
}

#[test]
fn resource_timing_initiator_url_stays_readonly_and_is_omitted_from_json() {
    let mut vm = new_storage_test_vm("https://resource-initiator-surface.test/");
    install_test_resource_recorder(&mut vm);
    assert_eq!(vm.eval(r#"
(() => {
  __recordResourceTiming('https://resource-initiator-surface.test/unknown');
  const entry = performance.getEntriesByType('resource')[0];
  const descriptor = Object.getOwnPropertyDescriptor(PerformanceResourceTiming.prototype, 'initiatorUrl');
  const snapshot = entry.toJSON();
  let rejects = 0;
  for (const receiver of [{}, PerformanceResourceTiming.prototype, new Proxy(entry, {})]) {
    try { descriptor.get.call(receiver); } catch (error) { if (error instanceof TypeError) rejects++; }
  }
  entry.initiatorUrl = 'forged';
  return JSON.stringify([
    descriptor.get.name, descriptor.get.length, descriptor.set === undefined,
    descriptor.enumerable, descriptor.configurable,
    Object.hasOwn(entry, 'initiatorUrl'), entry.initiatorUrl,
    Object.hasOwn(snapshot, 'initiatorUrl'), Object.hasOwn(snapshot, 'id'), rejects
  ]);
})()
"#).unwrap(), r#"["get initiatorUrl",0,true,true,true,false,"",false,false,3]"#);
}

#[test]
fn legacy_navigation_timing_truncates_the_event_epoch_after_adding_elapsed_time() {
    for materialize in [false, true] {
        let mut vm = new_storage_test_vm("https://performance-boundary.test/");
        vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host| {
            let window = scope.get_current_context().global(scope);
            crate::context_bootstrap::bind_window_performance_seed(
                scope, window, "navigate", 1000.09,
            )
        })
        .unwrap();
        if materialize {
            vm.eval("performance.timing").unwrap();
        }
        vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host| {
            // Both samples are below 1 ms, but only the second crosses the
            // next integer epoch millisecond relative to the native origin.
            crate::context_bootstrap::project_document_lifecycle_timing(
                scope,
                [Some(0.45), Some(0.55), Some(0.90), Some(0.92)],
            );
            Ok(())
        })
        .unwrap();
        let result = vm
            .eval(
                r#"
                (() => {
                    const timing = performance.timing;
                    const navigation = performance.getEntriesByType("navigation")[0];
                    return JSON.stringify([timing.navigationStart, timing.loadEventStart,
                        timing.loadEventEnd, navigation.loadEventStart, navigation.loadEventEnd]);
                })()
                "#,
            )
            .unwrap();
        assert_eq!(
            result, "[1000,1000,1001,0.9,1]",
            "materialize = {materialize}"
        );
    }
}
