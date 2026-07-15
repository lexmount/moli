use super::*;

#[cfg(feature = "devtools")]
#[test]
fn event_counts_track_trusted_dispatch_before_listeners_even_before_first_read() {
    fn click(vm: &mut StandaloneScriptVmHarness) {
        for (kind, buttons) in [("mousedown", 1), ("mouseup", 0)] {
            vm.dispatch_mouse_event_at_point(20.0, 20.0, kind, 0, Some(buttons), 0.0, 0.0)
                .unwrap();
        }
    }

    let mut vm = new_parsed_test_vm(
        "https://event-counts.test/",
        r#"<!doctype html><body><button style="position:absolute;left:0;top:0;width:160px;height:90px">click</button>"#,
    );
    publish_layout_for_test(&mut vm);
    // No listeners, and neither Performance nor EventCounts has been requested.
    click(&mut vm);
    assert_eq!(
        vm.eval(
            r#"
            const button = document.querySelector('button');
            const counts = performance.eventCounts;
            button.dispatchEvent(new MouseEvent('click'));
            button.click();
            let last, during;
            button.addEventListener('click', event => {
                last = event;
                during = counts.get('click');
            }, {once: true});
            ['mousedown', 'mouseup', 'click'].map(name => counts.get(name)).join()
            "#,
        )
        .unwrap(),
        "1,1,1"
    );
    click(&mut vm);
    assert_eq!(
        vm.eval("button.dispatchEvent(last); [during, last.isTrusted, counts.get('click')].join()")
            .unwrap(),
        "2,false,2"
    );
}

#[test]
fn invalid_mark_time_precedes_detail_serialization_and_failed_marks_stay_unbuffered() {
    let mut vm = new_parsed_test_vm(
        "https://mark-errors-before-buffering.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const log = [];
  const marker = {};
  const detail = {
    get field() {
      log.push('detail');
      throw marker;
    },
  };
  for (const startTime of [-1, 5]) {
    try { performance.mark('failed', { detail, startTime }); }
    catch (error) { log.push(error === marker ? 'marker' : error.name); }
  }
  return [log.join(), performance.getEntriesByName('failed').length].join('|');
})()
"#,
        )
        .expect("validate mark time before serializing detail");
    assert_eq!(result, "TypeError,detail,marker|0");
}

#[test]
fn document_readiness_events_precede_domcontentloaded_and_window_load() {
    let mut vm = new_storage_test_vm("https://document-readiness-events.test/");

    vm.eval(
        r#"
        globalThis.__documentReadinessEvents = [];
        globalThis.__windowLoadCalled = false;
        document.addEventListener("readystatechange", () => {
          globalThis.__documentReadinessEvents.push(`readystatechange:${document.readyState}`);
          if (document.readyState === "complete") {
            globalThis.__documentReadinessEvents.push(
              `load-before-complete-listener:${globalThis.__windowLoadCalled}`
            );
            window.addEventListener("load", () => {
              globalThis.__documentReadinessEvents.push("late-load-listener");
            }, { once: true });
          }
        });
        document.addEventListener("DOMContentLoaded", () => {
          globalThis.__documentReadinessEvents.push(`DOMContentLoaded:${document.readyState}`);
        });
        window.addEventListener("load", () => {
          globalThis.__windowLoadCalled = true;
          globalThis.__documentReadinessEvents.push(`load:${document.readyState}`);
        }, { once: true });
        "installed";
        "#,
    )
    .expect("document readiness listeners should install");
    let owner = vm
        .current_main_document_task_owner()
        .expect("readiness test requires a current document owner");
    let interactive = vm
        .finish_current_main_document_parsing(owner)
        .expect("parser completion should prepare the interactive transition");

    vm.execute_post_parse_lifecycle_work_best_effort(
        PostParseLifecycleWork::ApplyMainDocumentInteractive(interactive),
    )
    .expect("interactive lifecycle work should dispatch");
    vm.execute_post_parse_lifecycle_work_best_effort(
        PostParseLifecycleWork::DispatchDomContentLoaded { owner },
    )
    .expect("DOMContentLoaded lifecycle work should dispatch");
    vm.dispatch_main_document_window_load_lifecycle(owner)
        .expect("window load lifecycle work should dispatch");

    let events = vm
        .eval("JSON.stringify(globalThis.__documentReadinessEvents)")
        .expect("document readiness event order should evaluate");
    assert_eq!(
        events,
        r#"["readystatechange:interactive","DOMContentLoaded:interactive","readystatechange:complete","load-before-complete-listener:false","load:complete","late-load-listener"]"#
    );
}

#[test]
fn lazy_navigation_timing_keeps_the_initial_url_after_push_state() {
    let mut vm = new_storage_test_vm("https://navigation-timing.test/start?q=1#original");
    let result = vm.eval(
        r#"
        history.replaceState(null, "", "/middle");
        history.pushState(null, "", "/later");
        const entry = performance.getEntriesByType("navigation")[0];
        JSON.stringify([document.URL, entry.name, performance.getEntriesByName(document.URL, "navigation").length])
        "#,
    ).unwrap();
    assert_eq!(
        result,
        r#"["https://navigation-timing.test/later","https://navigation-timing.test/start?q=1#original",0]"#,
    );
}

#[test]
fn lazy_navigation_timing_keeps_the_child_creation_url_after_a_fragment_change() {
    let mut vm = new_parsed_test_vm("https://navigation-timing.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
        const frame = document.body.appendChild(document.createElement("iframe"));
        const child = frame.contentWindow;
        child.location.hash = "updated";
        const entries = child.performance.getEntriesByType("navigation");
        JSON.stringify([child.location.href, entries.map(entry => entry.name)])
        "#,
        )
        .unwrap();
    assert_eq!(result, r#"["about:blank#updated",["about:blank"]]"#);
}

#[test]
fn performance_navigation_timing_constructor_matches_navigation_entries() {
    let mut vm = new_storage_test_vm("https://performance-navigation-timing.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const navigation = performance.getEntriesByType("navigation")[0];
              const attributeNames = [
                "initiatorType",
                "nextHopProtocol",
                "workerStart",
                "redirectStart",
                "redirectEnd",
                "fetchStart",
                "domainLookupStart",
                "domainLookupEnd",
                "connectStart",
                "connectEnd",
                "secureConnectionStart",
                "requestStart",
                "responseStart",
                "responseEnd",
                "transferSize",
                "encodedBodySize",
                "decodedBodySize",
                "unloadEventStart",
                "unloadEventEnd",
                "domInteractive",
                "domContentLoadedEventStart",
                "domContentLoadedEventEnd",
                "domComplete",
                "loadEventStart",
                "loadEventEnd",
                "type",
                "redirectCount"
              ];
              const descriptorStable = name => {
                const descriptor =
                  Object.getOwnPropertyDescriptor(PerformanceNavigationTiming.prototype, name)
                  ?? Object.getOwnPropertyDescriptor(PerformanceResourceTiming.prototype, name);
                return !!descriptor
                  && typeof descriptor.get === "function"
                  && descriptor.get.name === `get ${name}`
                  && descriptor.get.length === 0
                  && descriptor.set === undefined
                  && descriptor.enumerable === true
                  && descriptor.configurable === true
                  && !Object.prototype.hasOwnProperty.call(navigation, name);
              };
              let constructError = "";
              try {
                new PerformanceNavigationTiming();
              } catch (error) {
                constructError = error.name;
              }
              return JSON.stringify({
                ctor: typeof PerformanceNavigationTiming,
                name: navigation && navigation.name,
                entryType: navigation && navigation.entryType,
                isNavigationTiming: navigation instanceof PerformanceNavigationTiming,
                isResourceTiming: navigation instanceof PerformanceResourceTiming,
                constructorParent: Object.getPrototypeOf(PerformanceNavigationTiming) === PerformanceResourceTiming,
                prototypeParent: Object.getPrototypeOf(PerformanceNavigationTiming.prototype) === PerformanceResourceTiming.prototype,
                inheritsPerformanceEntry: PerformanceNavigationTiming.prototype instanceof PerformanceEntry,
                prototypeAttributeNames: Object.getOwnPropertyNames(PerformanceNavigationTiming.prototype)
                  .filter(name => attributeNames.includes(name))
                  .join(","),
                descriptorsStable: attributeNames.every(descriptorStable),
                constructError,
              });
            })()
            "#,
        )
        .expect("performance navigation timing probe should evaluate");

    assert_eq!(
        result,
        r#"{"ctor":"function","name":"https://performance-navigation-timing.test/","entryType":"navigation","isNavigationTiming":true,"isResourceTiming":true,"constructorParent":true,"prototypeParent":true,"inheritsPerformanceEntry":true,"prototypeAttributeNames":"unloadEventStart,unloadEventEnd,domInteractive,domContentLoadedEventStart,domContentLoadedEventEnd,domComplete,loadEventStart,loadEventEnd,type,redirectCount","descriptorsStable":true,"constructError":"TypeError"}"#
    );
}

#[test]
fn performance_entries_hide_backing_slots_and_ignore_spoofing() {
    let mut vm = new_storage_test_vm("https://performance-entry-slots.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const internalNames = entry => Object.getOwnPropertyNames(entry)
                .filter(name => name.startsWith("__moliPerformance"))
                .sort();
              const stringify = value => value === undefined ? "undefined" : String(value);
              const accessorShape = (prototype, receiver, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                return [
                  name,
                  !!descriptor,
                  typeof descriptor?.get,
                  descriptor?.get?.name,
                  descriptor?.get?.length,
                  typeof descriptor?.set,
                  descriptor?.enumerable,
                  descriptor?.configurable,
                  Object.prototype.hasOwnProperty.call(receiver, name)
                ].join(":");
              };
              const navigation = performance.getEntriesByType("navigation")[0];
              const mark = performance.mark("real-mark");
              const measure = performance.measure("real-measure", {
                start: 1,
                duration: 2,
                detail: { source: "real" }
              });
              const initialNavigationNames = internalNames(navigation);
              const initialMarkNames = internalNames(mark);
              const initialMeasureNames = internalNames(measure);
              Object.defineProperties(mark, {
                __moliPerformanceEntryName: { value: "spoof", configurable: true },
                __moliPerformanceEntryType: { value: "resource", configurable: true },
                __moliPerformanceEntryStartTime: { value: 99, configurable: true },
                __moliPerformanceEntryDuration: { value: 99, configurable: true },
                __moliPerformanceEntryDetail: { value: "spoof", configurable: true }
              });
              Object.defineProperties(navigation, {
                __moliPerformanceEntryDuration: { value: 99, configurable: true },
                __moliPerformanceNavigationTimingLoadEventEnd: { value: 99, configurable: true },
                __moliPerformanceNavigationTimingType: { value: "reload", configurable: true }
              });
              const entryNameGetter =
                Object.getOwnPropertyDescriptor(PerformanceEntry.prototype, "name").get;
              const navTypeGetter =
                Object.getOwnPropertyDescriptor(PerformanceNavigationTiming.prototype, "type").get;
              const navLoadGetter =
                Object.getOwnPropertyDescriptor(PerformanceNavigationTiming.prototype, "loadEventEnd").get;
              const resourceGetters = [
                "initiatorType",
                "nextHopProtocol",
                "workerStart",
                "redirectStart",
                "redirectEnd",
                "fetchStart",
                "domainLookupStart",
                "domainLookupEnd",
                "connectStart",
                "connectEnd",
                "secureConnectionStart",
                "requestStart",
                "responseStart",
                "responseEnd",
                "transferSize",
                "encodedBodySize",
                "decodedBodySize",
                "renderBlockingStatus",
                "responseStatus",
                "contentType"
              ].map((name) => Object.getOwnPropertyDescriptor(PerformanceResourceTiming.prototype, name).get);
              const fake = {
                __moliPerformanceEntryName: "fake",
                __moliPerformanceNavigationTimingType: "reload",
                __moliPerformanceNavigationTimingLoadEventEnd: 99
              };
              const getterResult = (getter, receiver) => {
                try {
                  return stringify(getter.call(receiver));
                } catch (error) {
                  return error.name;
                }
              };
              return JSON.stringify({
                initialNavigationNames,
                initialMarkNames,
                initialMeasureNames,
                markName: mark.name,
                markEntryType: mark.entryType,
                markStartSpoofIgnored: mark.startTime !== 99,
                markDuration: mark.duration,
                markDetailNull: mark.detail === null,
                measureDetail: measure.detail.source,
                entryDescriptors: [
                  "name",
                  "entryType",
                  "startTime",
                  "duration"
                ].map(name => accessorShape(PerformanceEntry.prototype, mark, name)),
                detailDescriptors: [
                  accessorShape(PerformanceMark.prototype, mark, "detail"),
                  accessorShape(PerformanceMeasure.prototype, measure, "detail")
                ],
                resourceDescriptors: [
                  "initiatorType",
                  "nextHopProtocol",
                  "workerStart",
                  "redirectStart",
                  "redirectEnd",
                  "fetchStart",
                  "domainLookupStart",
                  "domainLookupEnd",
                  "connectStart",
                  "connectEnd",
                  "secureConnectionStart",
                  "requestStart",
                  "responseStart",
                  "responseEnd",
                  "transferSize",
                  "encodedBodySize",
                  "decodedBodySize",
                  "renderBlockingStatus",
                  "responseStatus",
                  "contentType"
                ].map(name => accessorShape(PerformanceResourceTiming.prototype, navigation, name)),
                navigationType: navigation.type,
                navigationLoadEventEnd: navigation.loadEventEnd,
                navigationDuration: navigation.duration,
                byRealMark: performance.getEntriesByName("real-mark", "mark").length,
                bySpoofMark: performance.getEntriesByName("spoof", "resource").length,
                fakeName: getterResult(entryNameGetter, fake),
                fakeNavigationType: getterResult(navTypeGetter, fake),
                fakeLoadEventEnd: getterResult(navLoadGetter, fake),
                fakeResourceValues: resourceGetters.map(getter => getterResult(getter, {})).join("|")
              });
            })()
            "#,
        )
        .expect("performance entry slot spoofing probe should evaluate");

    assert_eq!(
        result,
        r#"{"initialNavigationNames":[],"initialMarkNames":[],"initialMeasureNames":[],"markName":"real-mark","markEntryType":"mark","markStartSpoofIgnored":true,"markDuration":0,"markDetailNull":true,"measureDetail":"real","entryDescriptors":["name:true:function:get name:0:undefined:true:true:false","entryType:true:function:get entryType:0:undefined:true:true:false","startTime:true:function:get startTime:0:undefined:true:true:false","duration:true:function:get duration:0:undefined:true:true:false"],"detailDescriptors":["detail:true:function:get detail:0:undefined:true:true:false","detail:true:function:get detail:0:undefined:true:true:false"],"resourceDescriptors":["initiatorType:true:function:get initiatorType:0:undefined:true:true:false","nextHopProtocol:true:function:get nextHopProtocol:0:undefined:true:true:false","workerStart:true:function:get workerStart:0:undefined:true:true:false","redirectStart:true:function:get redirectStart:0:undefined:true:true:false","redirectEnd:true:function:get redirectEnd:0:undefined:true:true:false","fetchStart:true:function:get fetchStart:0:undefined:true:true:false","domainLookupStart:true:function:get domainLookupStart:0:undefined:true:true:false","domainLookupEnd:true:function:get domainLookupEnd:0:undefined:true:true:false","connectStart:true:function:get connectStart:0:undefined:true:true:false","connectEnd:true:function:get connectEnd:0:undefined:true:true:false","secureConnectionStart:true:function:get secureConnectionStart:0:undefined:true:true:false","requestStart:true:function:get requestStart:0:undefined:true:true:false","responseStart:true:function:get responseStart:0:undefined:true:true:false","responseEnd:true:function:get responseEnd:0:undefined:true:true:false","transferSize:true:function:get transferSize:0:undefined:true:true:false","encodedBodySize:true:function:get encodedBodySize:0:undefined:true:true:false","decodedBodySize:true:function:get decodedBodySize:0:undefined:true:true:false","renderBlockingStatus:true:function:get renderBlockingStatus:0:undefined:true:true:false","responseStatus:true:function:get responseStatus:0:undefined:true:true:false","contentType:true:function:get contentType:0:undefined:true:true:false"],"navigationType":"navigate","navigationLoadEventEnd":0,"navigationDuration":0,"byRealMark":1,"bySpoofMark":0,"fakeName":"TypeError","fakeNavigationType":"TypeError","fakeLoadEventEnd":"TypeError","fakeResourceValues":"TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError|TypeError"}"#
    );
}

#[test]
fn clearing_same_named_marks_and_measures_respects_the_entry_type() {
    let mut vm = new_parsed_test_vm(
        "https://timing-clear-by-entry-type.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const p = performance;
  p.mark('shared', { startTime: 7 });
  const measure = p.measure('shared', { start: 1, end: 3 });
  p.clearMarks('shared');
  const log = [p.getEntriesByName('shared').length, p.getEntriesByName('shared')[0] === measure];
  try { p.measure('missing', 'shared'); }
  catch (error) { log.push(error.name); }
  p.mark('shared', { startTime: 4 });
  p.clearMeasures('shared');
  log.push(p.getEntriesByName('shared').length, p.getEntriesByName('missing').length);
  log.push(p.measure('after', { start: 'shared', end: 10 }).duration);
  return log.join('|');
})()
"#,
        )
        .expect("clear marks and measures independently under a shared name");
    assert_eq!(result, "1|true|SyntaxError|1|0|6");
}

#[test]
fn performance_entry_ids_follow_the_current_navigation() {
    let mut vm = new_storage_test_vm("https://performance-entry-identity.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const navigation = performance.getEntriesByType("navigation")[0];
              const mark = performance.mark("identity-mark", { startTime: 1 });
              const measure = performance.measure("identity-measure", {
                start: 1,
                duration: 2
              });
              const detached = new PerformanceMark("detached", { startTime: 3 });
              const markJson = mark.toJSON();
              const descriptors = ["id", "navigationId"].map(name => {
                const descriptor = Object.getOwnPropertyDescriptor(
                  PerformanceEntry.prototype,
                  name
                );
                return [
                  name,
                  typeof descriptor?.get,
                  descriptor?.get?.name,
                  descriptor?.get?.length,
                  typeof descriptor?.set,
                  descriptor?.enumerable,
                  descriptor?.configurable
                ].join(":");
              });
              return JSON.stringify({
                descriptors,
                navigation:
                  Number.isSafeInteger(navigation.id)
                  && navigation.id > 0
                  && navigation.navigationId === navigation.id,
                queued:
                  Number.isSafeInteger(mark.id)
                  && Number.isSafeInteger(measure.id)
                  && navigation.id < mark.id
                  && mark.id < measure.id
                  && mark.navigationId === navigation.id
                  && measure.navigationId === navigation.id,
                detached: detached.id === 0 && detached.navigationId === 0,
                json:
                  Object.keys(markJson).join(",") ===
                    "name,entryType,startTime,duration,navigationId"
                  && !Object.hasOwn(markJson, "id")
                  && markJson.navigationId === navigation.id
              });
            })()
            "#,
        )
        .expect("PerformanceEntry identity probe should evaluate");

    assert_eq!(
        result,
        r#"{"descriptors":["id:function:get id:0:undefined:true:true","navigationId:function:get navigationId:0:undefined:true:true"],"navigation":true,"queued":true,"detached":true,"json":true}"#
    );
}

#[test]
fn measure_resolves_named_marks_after_converting_the_options_dictionary() {
    let mut vm = new_parsed_test_vm(
        "https://measure-reentrant-boundary.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  performance.mark('start', { startTime: 3 });
  const result = performance.measure('interval', {
    get detail() {
      performance.clearMarks('start');
      performance.mark('start', { startTime: 6 });
      return 42;
    },
    start: 'start',
    end: 10,
  });
  return [result.startTime, result.duration, result.detail].join('|');
})()
"#,
        )
        .expect("resolve measure boundaries after option getters run");
    assert_eq!(result, "6|4|42");
}

#[test]
fn performance_measure_uses_native_legacy_boundaries_even_if_timing_is_shadowed() {
    let mut vm = new_storage_html_test_vm("https://measure-native-timing.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const p = window.performance;
            const t = p.timing;
            let reads = 0;
            const start = p.measure('baseline', 'fetchStart').startTime;
            for (const name of ['navigationStart', 'fetchStart', 'redirectStart']) {
              Object.defineProperty(t, name, {configurable:true, get() { reads++; return 0; }});
            }
            try {
              if (p.measure('origin', 'navigationStart').startTime !== 0) return 'origin';
              if (p.measure('fetch', 'fetchStart').startTime !== start) return 'fetch';
              try { p.measure('redirect', 'redirectStart'); return 'redirect'; }
              catch (e) { if (e.name !== 'InvalidAccessError') return e.name; }
              p.mark('ordinary', {startTime: 42});
              return !reads && p.measure('mark', 'ordinary').startTime === 42 ? 'ok' : 'getter';
            } finally {
              for (const name of ['navigationStart', 'fetchStart', 'redirectStart']) delete t[name];
            }
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn mark_and_measure_clone_internal_aliases_at_distinct_points_in_time() {
    let mut vm = new_parsed_test_vm(
        "https://timing-clone-detail-graph.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const child = { value: 1 };
  const detail = { a: child, b: child };
  detail.self = detail;
  const mark = performance.mark('graph-start', { detail });
  child.value = 9;
  const measure = performance.measure('graph-end', { detail, start: 0 });
  const a = mark.detail;
  const b = measure.detail;
  return [
    a.a === a.b, a.self === a, a.a.value,
    b.a === b.b, b.self === b, b.a.value, a !== b,
  ].join('|');
})()
"#,
        )
        .expect("snapshot cyclic User Timing detail at each call");
    assert_eq!(result, "true|true|1|true|true|9|true");
}

#[test]
fn performance_user_timing_enforces_mark_and_measure_boundaries() {
    let mut vm = new_storage_test_vm("https://performance-user-timing-boundaries.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const capture = callback => {
                try {
                  callback();
                  return "none";
                } catch (error) {
                  return `${error.name}:${error.code}`;
                }
              };
              performance.mark("later", { startTime: 5 });
              const sourceDetail = { value: 1 };
              const cloned = performance.measure("cloned", {
                start: 1,
                duration: 2,
                detail: sourceDetail
              });
              sourceDetail.value = 9;
              const negative = performance.measure(
                "negative-duration",
                "later",
                "navigationStart"
              );
              const legacyPendingNames = [
                "unloadEventStart",
                "unloadEventEnd",
                "redirectStart",
                "redirectEnd",
                "secureConnectionStart",
                "domInteractive",
                "domContentLoadedEventStart",
                "domContentLoadedEventEnd",
                "domComplete",
                "loadEventStart",
                "loadEventEnd"
              ];
              return JSON.stringify({
                reservedMark: capture(() => performance.mark("navigationStart")),
                missingMark: capture(() => performance.measure("missing", "does-not-exist")),
                numericLegacyMark: capture(() => performance.measure("number", 51.15, "later")),
                unavailableTiming: capture(() => performance.measure("pending", "redirectStart")),
                detailOnlyOptions: capture(() => performance.measure("detail-only", { detail: 1 })),
                overSpecifiedOptions: capture(() => performance.measure("all", {
                  start: 1,
                  duration: 2,
                  end: 3
                })),
                negativeMark: capture(() => performance.mark("bad-mark", { startTime: -1 })),
                infiniteMark: capture(() => performance.mark("bad-infinite", { startTime: Infinity })),
                negativeBoundary: capture(() => performance.measure("bad-boundary", { start: -1 })),
                negativeDuration: negative.duration,
                navigationStartTime: performance.measure("from-navigation", "navigationStart").startTime,
                pendingTimingStartsAtZero: legacyPendingNames.every(name => performance.timing[name] === 0),
                clonedDetail: `${cloned.detail.value}:${cloned.detail === sourceDetail}`,
                navigationEntryIsNotMark: capture(() => performance.measure("entry-name", location.href))
              });
            })()
            "#,
        )
        .expect("User Timing boundary probe should evaluate");

    assert_eq!(
        result,
        r#"{"reservedMark":"SyntaxError:12","missingMark":"SyntaxError:12","numericLegacyMark":"SyntaxError:12","unavailableTiming":"InvalidAccessError:15","detailOnlyOptions":"TypeError:undefined","overSpecifiedOptions":"TypeError:undefined","negativeMark":"TypeError:undefined","infiniteMark":"TypeError:undefined","negativeBoundary":"TypeError:undefined","negativeDuration":-5,"navigationStartTime":0,"pendingTimingStartsAtZero":true,"clonedDetail":"1:false","navigationEntryIsNotMark":"SyntaxError:12"}"#
    );
}

#[test]
fn detached_performance_mark_cannot_replace_an_enqueued_measure_boundary() {
    let mut vm = new_parsed_test_vm(
        "https://constructed-mark-boundary.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const mark = performance.mark('boundary', { startTime: 2 });
  const detached = new PerformanceMark('boundary', { startTime: 8 });
  const result = performance.measure('interval', { start: 'boundary', end: 11 });
  const entries = performance.getEntriesByName('boundary');
  return [
    detached.startTime, mark.startTime, entries.length, entries[0] === mark, result.duration,
  ].join('|');
})()
"#,
        )
        .expect("exclude constructed marks from named measure boundaries");
    assert_eq!(result, "8|2|1|true|9");
}

#[test]
fn performance_mark_constructor_creates_detached_structured_entries() {
    let mut vm = new_storage_test_vm("https://performance-mark-constructor.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const capture = callback => {
                try {
                  callback();
                  return "none";
                } catch (error) {
                  return `${error.name}:${error.code}`;
                }
              };
              const sourceDetail = { state: "before" };
              const entry = new PerformanceMark("detached", {
                startTime: 2,
                detail: sourceDetail
              });
              sourceDetail.state = "after";
              class DerivedPerformanceMark extends PerformanceMark {}
              const derived = new DerivedPerformanceMark("derived", { startTime: 3 });
              return JSON.stringify({
                shape: [
                  entry instanceof PerformanceEntry,
                  entry instanceof PerformanceMark,
                  Object.prototype.toString.call(entry),
                  entry.name,
                  entry.entryType,
                  entry.startTime,
                  entry.duration
                ].join(":"),
                detail: `${entry.detail.state}:${entry.detail === entry.detail}:${entry.detail === sourceDetail}`,
                timelineEntries: performance.getEntriesByName("detached", "mark").length,
                derived: [
                  derived instanceof DerivedPerformanceMark,
                  derived instanceof PerformanceMark,
                  Object.getPrototypeOf(derived) === DerivedPerformanceMark.prototype,
                  derived.name,
                  derived.startTime
                ].join(":"),
                constructorInheritance:
                  Object.getPrototypeOf(PerformanceMark) === PerformanceEntry
                  && Object.getPrototypeOf(PerformanceMeasure) === PerformanceEntry,
                detailBrand: capture(() =>
                  Object.getOwnPropertyDescriptor(PerformanceMark.prototype, "detail")
                    .get.call(PerformanceMark.prototype)),
                methodBrands: [
                  performance.mark,
                  performance.clearMarks,
                  performance.measure,
                  performance.clearMeasures
                ].map(method => capture(() => method.call(null, "unbound"))).join("|"),
                withoutNew: capture(() => PerformanceMark("call")),
                missingName: capture(() => new PerformanceMark()),
                negativeStart: capture(() => new PerformanceMark("negative", { startTime: -1 })),
                infiniteStart: capture(() => new PerformanceMark("infinite", { startTime: Infinity })),
                reservedName: capture(() => new PerformanceMark("navigationStart")),
                cloneError: capture(() => new PerformanceMark("clone", {
                  detail: { value: Symbol() }
                }))
              });
            })()
            "#,
        )
        .expect("PerformanceMark constructor probe should evaluate");

    assert_eq!(
        result,
        r#"{"shape":"true:true:[object PerformanceMark]:detached:mark:2:0","detail":"before:true:false","timelineEntries":0,"derived":"true:true:true:derived:3","constructorInheritance":true,"detailBrand":"TypeError:undefined","methodBrands":"TypeError:undefined|TypeError:undefined|TypeError:undefined|TypeError:undefined","withoutNew":"TypeError:undefined","missingName":"TypeError:undefined","negativeStart":"TypeError:undefined","infiniteStart":"TypeError:undefined","reservedName":"SyntaxError:12","cloneError":"DataCloneError:25"}"#
    );
}

#[test]
fn performance_user_timing_enforces_mark_and_measure_boundaries() {
    let mut vm = new_storage_test_vm("https://performance-user-timing-boundaries.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const capture = callback => {
                try {
                  callback();
                  return "none";
                } catch (error) {
                  return `${error.name}:${error.code}`;
                }
              };
              performance.mark("later", { startTime: 5 });
              const sourceDetail = { value: 1 };
              const cloned = performance.measure("cloned", {
                start: 1,
                duration: 2,
                detail: sourceDetail
              });
              sourceDetail.value = 9;
              const negative = performance.measure(
                "negative-duration",
                "later",
                "navigationStart"
              );
              const legacyPendingNames = [
                "unloadEventStart",
                "unloadEventEnd",
                "redirectStart",
                "redirectEnd",
                "secureConnectionStart",
                "domInteractive",
                "domContentLoadedEventStart",
                "domContentLoadedEventEnd",
                "domComplete",
                "loadEventStart",
                "loadEventEnd"
              ];
              return JSON.stringify({
                reservedMark: capture(() => performance.mark("navigationStart")),
                missingMark: capture(() => performance.measure("missing", "does-not-exist")),
                numericLegacyMark: capture(() => performance.measure("number", 51.15, "later")),
                unavailableTiming: capture(() => performance.measure("pending", "redirectStart")),
                detailOnlyOptions: capture(() => performance.measure("detail-only", { detail: 1 })),
                overSpecifiedOptions: capture(() => performance.measure("all", {
                  start: 1,
                  duration: 2,
                  end: 3
                })),
                negativeMark: capture(() => performance.mark("bad-mark", { startTime: -1 })),
                infiniteMark: capture(() => performance.mark("bad-infinite", { startTime: Infinity })),
                negativeBoundary: capture(() => performance.measure("bad-boundary", { start: -1 })),
                negativeDuration: negative.duration,
                navigationStartTime: performance.measure("from-navigation", "navigationStart").startTime,
                pendingTimingStartsAtZero: legacyPendingNames.every(name => performance.timing[name] === 0),
                clonedDetail: `${cloned.detail.value}:${cloned.detail === sourceDetail}`,
                navigationEntryIsNotMark: capture(() => performance.measure("entry-name", location.href))
              });
            })()
            "#,
        )
        .expect("User Timing boundary probe should evaluate");

    assert_eq!(
        result,
        r#"{"reservedMark":"SyntaxError:12","missingMark":"SyntaxError:12","numericLegacyMark":"SyntaxError:12","unavailableTiming":"InvalidAccessError:15","detailOnlyOptions":"TypeError:undefined","overSpecifiedOptions":"TypeError:undefined","negativeMark":"TypeError:undefined","infiniteMark":"TypeError:undefined","negativeBoundary":"TypeError:undefined","negativeDuration":-5,"navigationStartTime":0,"pendingTimingStartsAtZero":true,"clonedDetail":"1:false","navigationEntryIsNotMark":"SyntaxError:12"}"#
    );
}

#[test]
fn performance_mark_constructor_creates_detached_structured_entries() {
    let mut vm = new_storage_test_vm("https://performance-mark-constructor.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const capture = callback => {
                try {
                  callback();
                  return "none";
                } catch (error) {
                  return `${error.name}:${error.code}`;
                }
              };
              const sourceDetail = { state: "before" };
              const entry = new PerformanceMark("detached", {
                startTime: 2,
                detail: sourceDetail
              });
              sourceDetail.state = "after";
              class DerivedPerformanceMark extends PerformanceMark {}
              const derived = new DerivedPerformanceMark("derived", { startTime: 3 });
              return JSON.stringify({
                shape: [
                  entry instanceof PerformanceEntry,
                  entry instanceof PerformanceMark,
                  Object.prototype.toString.call(entry),
                  entry.name,
                  entry.entryType,
                  entry.startTime,
                  entry.duration
                ].join(":"),
                detail: `${entry.detail.state}:${entry.detail === entry.detail}:${entry.detail === sourceDetail}`,
                timelineEntries: performance.getEntriesByName("detached", "mark").length,
                derived: [
                  derived instanceof DerivedPerformanceMark,
                  derived instanceof PerformanceMark,
                  Object.getPrototypeOf(derived) === DerivedPerformanceMark.prototype,
                  derived.name,
                  derived.startTime
                ].join(":"),
                constructorInheritance:
                  Object.getPrototypeOf(PerformanceMark) === PerformanceEntry
                  && Object.getPrototypeOf(PerformanceMeasure) === PerformanceEntry,
                detailBrand: capture(() =>
                  Object.getOwnPropertyDescriptor(PerformanceMark.prototype, "detail")
                    .get.call(PerformanceMark.prototype)),
                methodBrands: [
                  performance.mark,
                  performance.clearMarks,
                  performance.measure,
                  performance.clearMeasures
                ].map(method => capture(() => method.call(null, "unbound"))).join("|"),
                withoutNew: capture(() => PerformanceMark("call")),
                missingName: capture(() => new PerformanceMark()),
                negativeStart: capture(() => new PerformanceMark("negative", { startTime: -1 })),
                infiniteStart: capture(() => new PerformanceMark("infinite", { startTime: Infinity })),
                reservedName: capture(() => new PerformanceMark("navigationStart")),
                cloneError: capture(() => new PerformanceMark("clone", {
                  detail: { value: Symbol() }
                }))
              });
            })()
            "#,
        )
        .expect("PerformanceMark constructor probe should evaluate");

    assert_eq!(
        result,
        r#"{"shape":"true:true:[object PerformanceMark]:detached:mark:2:0","detail":"before:true:false","timelineEntries":0,"derived":"true:true:true:derived:3","constructorInheritance":true,"detailBrand":"TypeError:undefined","methodBrands":"TypeError:undefined|TypeError:undefined|TypeError:undefined|TypeError:undefined","withoutNew":"TypeError:undefined","missingName":"TypeError:undefined","negativeStart":"TypeError:undefined","infiniteStart":"TypeError:undefined","reservedName":"SyntaxError:12","cloneError":"DataCloneError:25"}"#
    );
}

#[test]
fn performance_entry_to_json_returns_native_base_snapshot() {
    let mut vm = new_storage_test_vm("https://performance-entry-json.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const mark = performance.mark("json-mark", { startTime: 12 });
              const measure = performance.measure("json-measure", {
                start: 3,
                duration: 4
              });
              Object.defineProperties(mark, {
                name: { value: "spoof-name", configurable: true },
                entryType: { value: "spoof-type", configurable: true },
                startTime: { value: 99, configurable: true },
                duration: { value: 99, configurable: true }
              });
              const descriptor =
                Object.getOwnPropertyDescriptor(PerformanceEntry.prototype, "toJSON");
              let fakeError = "";
              try {
                descriptor.value.call(Object.create(PerformanceEntry.prototype));
              } catch (error) {
                fakeError = error.name;
              }
              const markJson = mark.toJSON();
              const measureJson = measure.toJSON();
              const identities =
                !Object.hasOwn(markJson, "id")
                && markJson.navigationId === mark.navigationId
                && !Object.hasOwn(measureJson, "id")
                && measureJson.navigationId === measure.navigationId;
              delete markJson.navigationId;
              delete measureJson.navigationId;
              return JSON.stringify({
                descriptor: [
                  descriptor.value.name,
                  descriptor.value.length,
                  descriptor.enumerable,
                  descriptor.writable,
                  descriptor.configurable
                ].join(":"),
                inherited: PerformanceMark.prototype.toJSON === descriptor.value
                  && PerformanceMeasure.prototype.toJSON === descriptor.value
                  && !Object.prototype.hasOwnProperty.call(PerformanceMark.prototype, "toJSON")
                  && !Object.prototype.hasOwnProperty.call(PerformanceMeasure.prototype, "toJSON"),
                mark: markJson,
                measure: measureJson,
                identities,
                fakeError
              });
            })()
            "#,
        )
        .expect("PerformanceEntry toJSON probe should evaluate");

    assert_eq!(
        result,
        r#"{"descriptor":"toJSON:0:true:true:true","inherited":true,"mark":{"name":"json-mark","entryType":"mark","startTime":12,"duration":0},"measure":{"name":"json-measure","entryType":"measure","startTime":3,"duration":4},"identities":true,"fakeError":"TypeError"}"#
    );
}

#[test]
fn parser_script_network_results_populate_buffered_resource_timing_snapshots() {
    let document_url = Url::parse("https://resource-timing-script.test/").expect("document URL");
    let script_url = Url::parse("https://resource-timing-script.test/app.js").expect("script URL");
    let mut vm = new_storage_test_vm(document_url.as_str());
    let response = Ok(crate::types::NavigationResponse::from_head_and_text_body(
        moli_fetch::ResponseHead {
            status_text: None,
            final_url: script_url.clone(),
            status: 200,
            headers: vec![(
                "Content-Type".to_owned(),
                b"Application/JavaScript; charset=utf-8".to_vec(),
            )],
            request_cookie_report: None,
            cookie_set_reports: Vec::new(),
            redirected: false,
            redirect_chain: Vec::new(),
            from_cache: false,
            cache_state: Default::default(),
            network_metadata: Default::default(),
        },
        "void 0;".to_owned(),
    ));

    vm.record_script_resource_timing(document_url, script_url, &response);

    let result = vm
        .eval(
            r#"
            (() => {
              const observer = new PerformanceObserver(() => {});
              observer.observe({ type: "resource", buffered: true });
              const records = observer.takeRecords();
              const entry = records[0];
              const json = entry.toJSON();
              const toJSONDescriptor = Object.getOwnPropertyDescriptor(
                PerformanceResourceTiming.prototype,
                "toJSON"
              );
              let fakeToJSONError = "";
              try {
                toJSONDescriptor.value.call(Object.create(PerformanceResourceTiming.prototype));
              } catch (error) {
                fakeToJSONError = error.name;
              }
              const expectedJsonKeys = [
                "name",
                "entryType",
                "startTime",
                "duration",
                "navigationId",
                "initiatorType",
                "nextHopProtocol",
                "workerStart",
                "redirectStart",
                "redirectEnd",
                "fetchStart",
                "domainLookupStart",
                "domainLookupEnd",
                "connectStart",
                "connectEnd",
                "secureConnectionStart",
                "requestStart",
                "responseStart",
                "responseEnd",
                "transferSize",
                "encodedBodySize",
                "decodedBodySize",
                "renderBlockingStatus",
                "responseStatus",
                "contentType"
              ];
              return JSON.stringify({
                length: records.length,
                name: entry.name,
                entryType: entry.entryType,
                initiatorType: entry.initiatorType,
                instance: entry instanceof PerformanceResourceTiming,
                responseStatus: entry.responseStatus,
                contentType: entry.contentType,
                renderBlockingStatusValid:
                  entry.renderBlockingStatus === "blocking"
                    || entry.renderBlockingStatus === "non-blocking",
                transferSizePositive: entry.transferSize > entry.encodedBodySize,
                encodedBodySize: entry.encodedBodySize,
                decodedBodySize: entry.decodedBodySize,
                identity:
                  Number.isSafeInteger(entry.id)
                  && entry.id > 0
                  && entry.navigationId ===
                    performance.getEntriesByType("navigation")[0].id,
                jsonOwnKeys: expectedJsonKeys.every(key =>
                  Object.prototype.hasOwnProperty.call(json, key)),
                jsonMatchesEntry: expectedJsonKeys.every(key => json[key] === entry[key]),
                jsonOmitsInternalFields:
                  !Object.hasOwn(json, "id") && !Object.hasOwn(json, "initiatorUrl"),
                toJSONDescriptor: [
                  toJSONDescriptor.value.name,
                  toJSONDescriptor.value.length,
                  toJSONDescriptor.enumerable,
                  toJSONDescriptor.writable,
                  toJSONDescriptor.configurable
                ].join(":"),
                fakeToJSONError
              });
            })()
            "#,
        )
        .expect("script resource timing snapshot probe should evaluate");

    assert_eq!(
        result,
        r#"{"length":1,"name":"https://resource-timing-script.test/app.js","entryType":"resource","initiatorType":"script","instance":true,"responseStatus":200,"contentType":"text/javascript","renderBlockingStatusValid":true,"transferSizePositive":true,"encodedBodySize":7,"decodedBodySize":7,"identity":true,"jsonOwnKeys":true,"jsonMatchesEntry":true,"jsonOmitsInternalFields":true,"toJSONDescriptor":"toJSON:0:true:true:true","fakeToJSONError":"TypeError"}"#
    );
}

#[test]
fn user_timing_boundaries_and_clears_preserve_distinct_lone_surrogates() {
    let mut vm = new_parsed_test_vm(
        "https://timing-mark-utf16-identity.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const start = 'mark\ud800';
  const end = 'mark\ud801';
  const first = performance.mark(start, {startTime: 4});
  const second = performance.mark(end, {startTime: 6});
  const interval = performance.measure('interval', {start, end});
  performance.clearMarks(start);
  return [
    first.name.charCodeAt(4), second.name.charCodeAt(4), interval.startTime, interval.duration,
    performance.getEntriesByName(start).length, performance.getEntriesByName(end)[0] === second,
  ].join('|');
})()
"#,
        )
        .expect("resolve and clear distinct UTF-16 mark names");
    assert_eq!(result, "55296|55297|4|2|0|true");
}

#[test]
fn performance_json_keeps_native_timing_and_navigation_references() {
    let mut vm = new_storage_html_test_vm("https://performance-json-identities.test/");
    let result = vm.eval(r##"
        (() => {
            const p = window.performance;
            const first = p.toJSON();
            if (first.timing !== p.timing || first.navigation !== p.navigation) return 'identity';
            const origin = p.timeOrigin;
            let reads = 0;
            for (const name of ['timeOrigin', 'timing', 'navigation']) {
              Object.defineProperty(p, name, {configurable:true, get() { reads++; return null; }});
            }
            try {
              const second = p.toJSON();
              if (reads || first === second || second.timeOrigin !== origin) return 'native';
              if (second.timing !== first.timing || second.navigation !== first.navigation) return 'reuse';
              const json = JSON.parse(JSON.stringify(second));
              return json.navigation.type === first.navigation.type &&
                     json.timing.navigationStart === first.timing.navigationStart ? 'ok' : 'nested';
            } finally {
              for (const name of ['timeOrigin', 'timing', 'navigation']) delete p[name];
            }
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn performance_root_slots_ignore_reflection_and_spoofing() {
    let mut vm = new_storage_test_vm("https://performance-root-slots.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const internalNames = object => Object.getOwnPropertyNames(object)
                .filter(name => name.startsWith("__moliPerformance"))
                .sort();
              const accessorStable = (prototype, receiver, name, enumerable) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                return !!descriptor
                  && typeof descriptor.get === "function"
                  && descriptor.get.name === `get ${name}`
                  && descriptor.get.length === 0
                  && descriptor.set === undefined
                  && descriptor.enumerable === enumerable
                  && descriptor.configurable === true
                  && !Object.prototype.hasOwnProperty.call(receiver, name);
              };
              const timing = performance.timing;
              const navigation = performance.navigation;
              const eventCounts = performance.eventCounts;
              const timeOrigin = performance.timeOrigin;
              const initialPerformanceNames = internalNames(performance);
              const initialNavigationNames = internalNames(navigation);
              const initialEventCountsNames = internalNames(eventCounts);
              Object.defineProperties(performance, {
                __moliPerformanceTimeOrigin: { value: 1, configurable: true },
                __moliPerformanceEntries: { value: [], configurable: true },
                __moliPerformanceTiming: { value: { spoof: true }, configurable: true },
                __moliPerformanceNavigation: { value: { type: 1 }, configurable: true },
                __moliPerformanceEventCounts: { value: { get: () => 99 }, configurable: true }
              });
              Object.defineProperties(navigation, {
                __moliPerformanceNavigationType: { value: 1, configurable: true },
                __moliPerformanceNavigationRedirectCount: { value: 9, configurable: true }
              });
              Object.defineProperty(eventCounts, "__moliPerformanceEventCountsValues", {
                value: [99],
                configurable: true
              });
              const performancePrototype = Object.getPrototypeOf(performance);
              const navigationPrototype = Object.getPrototypeOf(navigation);
              const eventCountsPrototype = Object.getPrototypeOf(eventCounts);
              const timeOriginGetter =
                Object.getOwnPropertyDescriptor(performancePrototype, "timeOrigin").get;
              const timingGetter =
                Object.getOwnPropertyDescriptor(performancePrototype, "timing").get;
              const navigationTypeGetter =
                Object.getOwnPropertyDescriptor(navigationPrototype, "type").get;
              const fakePerformance = {
                __moliPerformanceTimeOrigin: 1,
                __moliPerformanceTiming: { spoof: true }
              };
              const fakeNavigation = {
                __moliPerformanceNavigationType: 1
              };
              const fakeEventCounts = {
                __moliPerformanceEventCountsValues: [99]
              };
              const firstEntry = eventCounts.entries().next().value;
              const json = performance.toJSON();
              const receiverError = invoke => {
                let caught;
                try { invoke(); } catch (error) { caught = error; }
                if (!(caught instanceof TypeError)) throw new Error('spoofed Performance receiver was accepted');
                return caught.name;
              };
              return JSON.stringify({
                initialPerformanceNames,
                initialNavigationNames,
                initialEventCountsNames,
                timeOriginSpoofIgnored: performance.timeOrigin === timeOrigin,
                timingStable: performance.timing === timing,
                navigationStable: performance.navigation === navigation,
                eventCountsStable: performance.eventCounts === eventCounts,
                performanceDescriptorsStable: ["timeOrigin", "timing", "navigation", "eventCounts"]
                  .every(name => accessorStable(performancePrototype, performance, name, true)),
                entriesSpoofIgnored: performance.getEntriesByType("navigation").length,
                navigationType: navigation.type,
                navigationRedirectCount: navigation.redirectCount,
                navigationDescriptorsStable: ["type", "redirectCount"]
                  .every(name => accessorStable(navigationPrototype, navigation, name, true)),
                eventCountsClick: eventCounts.get("click"),
                eventCountsFirstValue: eventCounts.values().next().value,
                eventCountsFirstEntry: `${firstEntry[0]}:${firstEntry[1]}`,
                jsonTimeOriginStable: json.timeOrigin === timeOrigin,
                jsonNavigationType: json.navigation.type,
                fakeTimeOrigin: receiverError(() => timeOriginGetter.call(fakePerformance)),
                fakeTiming: receiverError(() => timingGetter.call(fakePerformance)),
                fakeNavigationType: receiverError(() => navigationTypeGetter.call(fakeNavigation)),
                fakeEventCountsGet: receiverError(() => eventCountsPrototype.get.call(fakeEventCounts, "click")),
                fakeEventCountsValue: receiverError(() => eventCountsPrototype.values.call(fakeEventCounts))
              });
            })()
            "#,
        )
        .expect("performance root slot spoofing probe should evaluate");

    assert_eq!(
        result,
        r#"{"initialPerformanceNames":[],"initialNavigationNames":[],"initialEventCountsNames":[],"timeOriginSpoofIgnored":true,"timingStable":true,"navigationStable":true,"eventCountsStable":true,"performanceDescriptorsStable":true,"entriesSpoofIgnored":1,"navigationType":0,"navigationRedirectCount":0,"navigationDescriptorsStable":true,"eventCountsClick":0,"eventCountsFirstValue":0,"eventCountsFirstEntry":"auxclick:0","jsonTimeOriginStable":true,"jsonNavigationType":0,"fakeTimeOrigin":"TypeError","fakeTiming":"TypeError","fakeNavigationType":"TypeError","fakeEventCountsGet":"TypeError","fakeEventCountsValue":"TypeError"}"#
    );
}

#[test]
fn performance_and_event_counts_prototype_methods_are_declared_operations() {
    let mut vm = new_storage_test_vm("https://performance-declared-methods.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const descriptorSummary = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                return [
                  name,
                  typeof descriptor?.value,
                  descriptor?.value?.name,
                  descriptor?.value?.length,
                  descriptor?.enumerable,
                  descriptor?.writable,
                  descriptor?.configurable
                ].join(":");
              };
              const accessorSummary = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                return [
                  name,
                  typeof descriptor?.get,
                  descriptor?.get?.name,
                  descriptor?.get?.length,
                  descriptor?.enumerable,
                  descriptor?.configurable,
                  descriptor?.set === undefined
                ].join(":");
              };
              const performanceDescriptors = [
                descriptorSummary(Performance.prototype, "now"),
                descriptorSummary(Performance.prototype, "toJSON"),
                descriptorSummary(Performance.prototype, "mark"),
                descriptorSummary(Performance.prototype, "clearMarks"),
                descriptorSummary(Performance.prototype, "measure"),
                descriptorSummary(Performance.prototype, "clearMeasures"),
                descriptorSummary(Performance.prototype, "getEntries"),
                descriptorSummary(Performance.prototype, "getEntriesByType"),
                descriptorSummary(Performance.prototype, "getEntriesByName")
              ];
              const eventCountsDescriptors = [
                descriptorSummary(EventCounts.prototype, "get"),
                descriptorSummary(EventCounts.prototype, "has"),
                descriptorSummary(EventCounts.prototype, "keys"),
                descriptorSummary(EventCounts.prototype, "values"),
                descriptorSummary(EventCounts.prototype, "entries"),
                descriptorSummary(EventCounts.prototype, "forEach")
              ];
              const iteratorDescriptor =
                Object.getOwnPropertyDescriptor(EventCounts.prototype, Symbol.iterator);
              const eventCounts = performance.eventCounts;
              const sizeDescriptor =
                Object.getOwnPropertyDescriptor(EventCounts.prototype, "size");
              eventCounts.size = 7;
              const seen = [];
              const context = { label: "ctx" };
              eventCounts.forEach(function(value, key, counts) {
                if (seen.length < 2) {
                  seen.push([this.label, key, value, counts === eventCounts].join(":"));
                }
              }, context);
              performance.mark("declared-mark");
              performance.measure("declared-measure", {
                start: 0,
                duration: 1,
                detail: { declared: true }
              });
              return JSON.stringify({
                performanceDescriptors,
                eventCountsDescriptors,
                iteratorAlias: iteratorDescriptor?.value === EventCounts.prototype.entries,
                iteratorDescriptor: [
                  iteratorDescriptor?.enumerable,
                  iteratorDescriptor?.writable,
                  iteratorDescriptor?.configurable
                ].join(":"),
                sizeDescriptor: accessorSummary(EventCounts.prototype, "size"),
                sizeGetterFake: (() => {
                  try { sizeDescriptor.get.call({ spoofed: true }); }
                  catch (error) { return error instanceof TypeError; }
                  return false;
                })(),
                performanceOwnMethods: Object.getOwnPropertyNames(performance)
                  .filter(name => name === "now" || name === "mark" || name === "getEntries")
                  .join(","),
                eventCountsOwnMethods: Object.getOwnPropertyNames(eventCounts)
                  .filter(name => name === "get" || name === "entries" || name === "forEach")
                  .join(","),
                eventCountsOwnSizeAfterSet: Object.prototype.hasOwnProperty.call(eventCounts, "size"),
                nowNumber: typeof performance.now() === "number",
                markCount: performance.getEntriesByName("declared-mark", "mark").length,
                measureDetail: performance.getEntriesByName("declared-measure", "measure")[0].detail.declared,
                typeCount: performance.getEntriesByType("measure").filter(entry => entry.name === "declared-measure").length,
                allCount: performance.getEntries().filter(entry => entry.name === "declared-measure").length,
                eventCountsSize: eventCounts.size,
                hasClick: eventCounts.has("click"),
                getClick: eventCounts.get("click"),
                firstKey: eventCounts.keys().next().value,
                firstValue: eventCounts.values().next().value,
                firstEntry: eventCounts[Symbol.iterator]().next().value.join(":"),
                forEachSeen: seen.join("|"),
                jsonHasTimeOrigin: typeof performance.toJSON().timeOrigin === "number"
              });
            })()
            "#,
        )
        .expect("performance declared prototype method probe should evaluate");

    assert_eq!(
        result,
        r#"{"performanceDescriptors":["now:function:now:0:true:true:true","toJSON:function:toJSON:0:true:true:true","mark:function:mark:1:true:true:true","clearMarks:function:clearMarks:0:true:true:true","measure:function:measure:1:true:true:true","clearMeasures:function:clearMeasures:0:true:true:true","getEntries:function:getEntries:0:true:true:true","getEntriesByType:function:getEntriesByType:1:true:true:true","getEntriesByName:function:getEntriesByName:1:true:true:true"],"eventCountsDescriptors":["get:function:get:1:true:true:true","has:function:has:1:true:true:true","keys:function:keys:0:true:true:true","values:function:values:0:true:true:true","entries:function:entries:0:true:true:true","forEach:function:forEach:1:true:true:true"],"iteratorAlias":true,"iteratorDescriptor":"false:true:true","sizeDescriptor":"size:function:get size:0:true:true:true","sizeGetterFake":true,"performanceOwnMethods":"","eventCountsOwnMethods":"","eventCountsOwnSizeAfterSet":false,"nowNumber":true,"markCount":1,"measureDetail":true,"typeCount":1,"allCount":1,"eventCountsSize":36,"hasClick":true,"getClick":0,"firstKey":"auxclick","firstValue":0,"firstEntry":"auxclick:0","forEachSeen":"ctx:auxclick:0:true|ctx:click:0:true","jsonHasTimeOrigin":true}"#
    );
}

#[test]
fn host_event_timestamp_uses_performance_private_time_origin() {
    let mut vm = new_storage_test_vm("https://performance-host-event-time.test/");

    vm.eval(
        r#"
        (() => {
          window.__hostEventTimestampProbe = null;
          document.addEventListener("DOMContentLoaded", event => {
            window.__hostEventTimestampProbe = {
              stamp: event.timeStamp,
              now: performance.now(),
              own: Object.prototype.hasOwnProperty.call(event, "timeStamp")
            };
          });
          Object.defineProperty(performance, "__moliPerformanceTimeOrigin", {
            value: 1,
            configurable: true
          });
          return "ready";
        })()
        "#,
    )
    .expect("host event timestamp setup should evaluate");

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("DOMContentLoaded should dispatch with a host event timestamp");

    let result = vm
        .eval(
            r#"
            (() => {
              const probe = window.__hostEventTimestampProbe;
              return JSON.stringify({
                observed: !!probe,
                withinNowRange: probe && probe.stamp >= 0 && probe.stamp <= probe.now,
                safeResolution: probe && Math.round(probe.stamp * 1000) % 5 === 0,
                ownTimeStamp: probe && probe.own
              });
            })()
            "#,
        )
        .expect("host event timestamp probe should evaluate");

    assert_eq!(
        result,
        r#"{"observed":true,"withinNowRange":true,"safeResolution":true,"ownTimeStamp":false}"#
    );
}

#[test]
fn performance_to_json_returns_declared_snapshot_objects() {
    let mut vm = new_storage_test_vm("https://performance-json.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const methodSummary = (object, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(object, name);
                return [
                  name,
                  typeof descriptor?.value,
                  descriptor?.value?.name,
                  descriptor?.value?.length,
                  descriptor?.enumerable,
                  descriptor?.writable,
                  descriptor?.configurable,
                  Object.prototype.hasOwnProperty.call(object, name)
                ].join(":");
              };
              const json = JSON.parse(JSON.stringify(performance.toJSON()));
              const timeOriginDescriptor = Object.getOwnPropertyDescriptor(json, "timeOrigin");
              const timingDescriptor = Object.getOwnPropertyDescriptor(json, "timing");
              const navigationDescriptor = Object.getOwnPropertyDescriptor(json, "navigation");
              const timingJson = performance.timing.toJSON();
              const navigationJson = performance.navigation.toJSON();
              const navigationEntry = performance.getEntriesByType("navigation")[0];
              const navigationEntryJson = navigationEntry.toJSON();
              return JSON.stringify({
                timeOriginNumber: typeof json.timeOrigin === "number",
                timeOriginEnumerable: timeOriginDescriptor && timeOriginDescriptor.enumerable === true,
                timingEnumerable: timingDescriptor && timingDescriptor.enumerable === true,
                navigationEnumerable: navigationDescriptor && navigationDescriptor.enumerable === true,
                timingSnapshot: json.timing.navigationStart === timingJson.navigationStart,
                navigationSnapshot: json.navigation.type === navigationJson.type,
                navigationEntrySnapshot: navigationEntryJson.type === navigationEntry.type
                  && navigationEntryJson.loadEventEnd === navigationEntry.loadEventEnd,
                timingOwn: Object.prototype.hasOwnProperty.call(json.timing, "navigationStart"),
                navigationOwn: Object.prototype.hasOwnProperty.call(json.navigation, "redirectCount"),
                toJsonDescriptors: [
                  methodSummary(PerformanceTiming.prototype, "toJSON"),
                  methodSummary(PerformanceNavigation.prototype, "toJSON"),
                  methodSummary(PerformanceNavigationTiming.prototype, "toJSON")
                ]
              });
            })()
            "#,
        )
        .expect("performance toJSON snapshot probe should evaluate");

    assert_eq!(
        result,
        r#"{"timeOriginNumber":true,"timeOriginEnumerable":true,"timingEnumerable":true,"navigationEnumerable":true,"timingSnapshot":true,"navigationSnapshot":true,"navigationEntrySnapshot":true,"timingOwn":true,"navigationOwn":true,"toJsonDescriptors":["toJSON:function:toJSON:0:true:true:true:true","toJSON:function:toJSON:0:true:true:true:true","toJSON:function:toJSON:0:true:true:true:true"]}"#
    );
}

#[test]
fn performance_navigation_observer_supports_idle_gap_probe() {
    let mut vm = new_storage_test_vm("https://performance-navigation-idle-gap.test/");
    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("DOMContentLoaded should update navigation timing");
    vm.dispatch_window_load_event()
        .expect("load should update navigation timing");

    let result = vm
        .eval(
            r#"
            (() => {
              const observer = new PerformanceObserver(() => {});
              observer.observe({ type: "navigation", buffered: true });
              const records = observer.takeRecords();
              observer.disconnect();
              const idleEvents = records
                .filter((entry) => entry.duration !== 0)
                .map((entry) => ({ start: entry.startTime, end: entry.startTime + entry.duration }));
              function firstIdleGap(events, minIdleGap) {
                const points = [];
                for (const { start, end } of events) {
                  points.push({ t: start, delta: 1 }, { t: end, delta: -1 });
                }
                points.sort((left, right) => left.t === right.t ? left.delta - right.delta : left.t - right.t);
                let depth = 0;
                for (let index = 0; index < points.length; index++) {
                  depth += points[index].delta;
                  if (depth === 0) {
                    const start = points[index].t;
                    const next = points[index + 1];
                    if (!next || next.t - start >= minIdleGap) return start;
                  }
                }
                throw new Error("no idle gap found");
              }
              let idleGapFound = false;
              try {
                idleGapFound = Number.isFinite(firstIdleGap(idleEvents, 100));
              } catch (_) {}
              const navigation = records[0];
              return JSON.stringify({
                supported: PerformanceObserver.supportedEntryTypes.join(","),
                records: records.length,
                entryType: navigation && navigation.entryType,
                finiteTiming: navigation
                  && Number.isFinite(navigation.startTime)
                  && Number.isFinite(navigation.duration),
                nonZeroDuration: navigation && navigation.duration > 0,
                idleGapFound
              });
            })()
            "#,
        )
        .expect("performance navigation idle-gap probe should evaluate");

    assert_eq!(
        result,
        r#"{"supported":"event,first-input,mark,measure,navigation,resource","records":1,"entryType":"navigation","finiteTiming":true,"nonZeroDuration":true,"idleGapFound":true}"#
    );
}

#[test]
fn performance_navigation_timing_updates_at_load_event_end() {
    let mut vm = new_storage_test_vm("https://performance-navigation-load.test/");

    let before = vm
        .eval(
            r#"
            (() => {
              const navigation = performance.getEntriesByType("navigation")[0];
              return JSON.stringify({
                duration: navigation.duration,
                loadEventEnd: navigation.loadEventEnd,
                byName: performance.getEntriesByName(location.href, "navigation").length,
                hasAttributes: [
                  "initiatorType",
                  "nextHopProtocol",
                  "domContentLoadedEventEnd",
                  "loadEventEnd",
                  "redirectCount",
                  "type"
                ].every((name) => name in navigation)
              });
            })()
            "#,
        )
        .expect("initial navigation timing probe should evaluate");
    assert_eq!(
        before,
        r#"{"duration":0,"loadEventEnd":0,"byName":1,"hasAttributes":true}"#
    );

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("DOMContentLoaded should update navigation timing");
    vm.dispatch_window_load_event()
        .expect("load should update navigation timing");

    let after = vm
        .eval(
            r#"
            (() => {
              const navigation = performance.getEntriesByType("navigation")[0];
              return JSON.stringify({
                durationMatchesLoadEnd: navigation.duration === navigation.loadEventEnd,
                durationPositive: navigation.duration > 0,
                legacyLoadMatches: Math.abs(
                  (performance.timing.loadEventEnd - performance.timing.navigationStart) -
                  navigation.loadEventEnd
                ) < 1,
                domOrder: navigation.domInteractive > 0
                  && navigation.domContentLoadedEventStart >= navigation.domInteractive
                  && navigation.domContentLoadedEventEnd >= navigation.domContentLoadedEventStart
                  && navigation.domComplete >= navigation.domContentLoadedEventEnd
                  && navigation.loadEventStart >= navigation.domComplete
                  && navigation.loadEventEnd >= navigation.loadEventStart,
              });
            })()
            "#,
        )
        .expect("completed navigation timing probe should evaluate");

    assert_eq!(
        after,
        r#"{"durationMatchesLoadEnd":true,"durationPositive":true,"legacyLoadMatches":true,"domOrder":true}"#
    );
}

#[test]
fn performance_navigation_lifecycle_timestamps_are_write_once_per_navigation() {
    let mut vm = new_storage_test_vm("https://performance-navigation-write-once.test/");

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("first DOMContentLoaded should update navigation timing");
    vm.dispatch_window_load_event()
        .expect("first load should update navigation timing");
    vm.eval(
        r#"
        globalThis.__initialNavigationLifecycleTiming = (() => {
          const navigation = performance.getEntriesByType("navigation")[0];
          return [
            navigation.domInteractive,
            navigation.domContentLoadedEventStart,
            navigation.domContentLoadedEventEnd,
            navigation.domComplete,
            navigation.loadEventStart,
            navigation.loadEventEnd
          ];
        })();
        "#,
    )
    .expect("initial navigation lifecycle timing should be captured");

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("repeated DOMContentLoaded should remain dispatchable");
    vm.dispatch_window_load_event()
        .expect("repeated load should remain dispatchable");

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const navigation = performance.getEntriesByType("navigation")[0];
              const current = [
                navigation.domInteractive,
                navigation.domContentLoadedEventStart,
                navigation.domContentLoadedEventEnd,
                navigation.domComplete,
                navigation.loadEventStart,
                navigation.loadEventEnd
              ];
              return current.every(
                (value, index) =>
                  value === globalThis.__initialNavigationLifecycleTiming[index]
              );
            })()
            "#,
        )
        .expect("repeated navigation lifecycle timing should be compared"),
        "true"
    );
}

#[test]
fn materialized_legacy_performance_timing_uses_integer_milliseconds() {
    const TIME_ORIGIN: f64 = 1_700_000_000_000.75;

    let mut vm = new_storage_test_vm("https://performance-legacy-integer-live.test/");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let window = scope.get_current_context().global(scope);
        crate::context_bootstrap::bind_window_performance_seed(
            scope,
            window,
            "navigate",
            TIME_ORIGIN,
        )
    })
    .expect("fractional Performance time origin should bind");

    let before = vm
        .eval(
            r#"
            (() => {
              const timing = performance.timing;
              globalThis.__legacyTimingBeforeLifecycle = timing;
              return JSON.stringify({
                timeOrigin: performance.timeOrigin,
                navigationStart: timing.navigationStart,
                allInteger: Object.values(timing.toJSON()).every(Number.isInteger)
              });
            })()
            "#,
        )
        .expect("initial legacy PerformanceTiming probe should evaluate");
    assert_eq!(
        before,
        r#"{"timeOrigin":1700000000000.7,"navigationStart":1700000000000,"allInteger":true}"#
    );

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("DOMContentLoaded should update materialized PerformanceTiming");
    vm.dispatch_window_load_event()
        .expect("load should update materialized PerformanceTiming");

    let after = vm
        .eval(
            r#"
            (() => {
              const timing = performance.timing;
              const navigation = performance.getEntriesByType("navigation")[0];
              const legacyLoadEnd = timing.loadEventEnd - timing.navigationStart;
              return JSON.stringify({
                stable: timing === globalThis.__legacyTimingBeforeLifecycle,
                allInteger: Object.values(timing.toJSON()).every(Number.isInteger),
                legacyLoadEndInteger: Number.isInteger(legacyLoadEnd),
                navigationHighResolution: Number.isFinite(navigation.loadEventEnd)
                  && navigation.loadEventEnd > 0,
                withinIntegerQuantization: Math.abs(
                  legacyLoadEnd - navigation.loadEventEnd
                ) < 1
              });
            })()
            "#,
        )
        .expect("completed materialized legacy PerformanceTiming probe should evaluate");
    assert_eq!(
        after,
        r#"{"stable":true,"allInteger":true,"legacyLoadEndInteger":true,"navigationHighResolution":true,"withinIntegerQuantization":true}"#
    );
}

#[test]
fn lazily_materialized_legacy_performance_timing_uses_integer_milliseconds() {
    const TIME_ORIGIN: f64 = 1_700_000_000_000.75;

    let mut vm = new_storage_test_vm("https://performance-legacy-integer-lazy.test/");
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _host_ptr| {
        let window = scope.get_current_context().global(scope);
        crate::context_bootstrap::bind_window_performance_seed(
            scope,
            window,
            "navigate",
            TIME_ORIGIN,
        )
    })
    .expect("fractional Performance time origin should bind");

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("DOMContentLoaded should record pending PerformanceTiming state");
    vm.dispatch_window_load_event()
        .expect("load should record pending PerformanceTiming state");

    let result = vm
        .eval(
            r#"
            (() => {
              const timing = performance.timing;
              const navigation = performance.getEntriesByType("navigation")[0];
              const legacyLoadEnd = timing.loadEventEnd - timing.navigationStart;
              return JSON.stringify({
                timeOrigin: performance.timeOrigin,
                navigationStart: timing.navigationStart,
                allInteger: Object.values(timing.toJSON()).every(Number.isInteger),
                legacyLoadEndInteger: Number.isInteger(legacyLoadEnd),
                navigationHighResolution: Number.isFinite(navigation.loadEventEnd)
                  && navigation.loadEventEnd > 0,
                withinIntegerQuantization: Math.abs(
                  legacyLoadEnd - navigation.loadEventEnd
                ) < 1
              });
            })()
            "#,
        )
        .expect("lazy legacy PerformanceTiming probe should evaluate");
    assert_eq!(
        result,
        r#"{"timeOrigin":1700000000000.7,"navigationStart":1700000000000,"allInteger":true,"legacyLoadEndInteger":true,"navigationHighResolution":true,"withinIntegerQuantization":true}"#
    );
}

#[test]
fn performance_navigation_observer_receives_entry_at_load_event_end() {
    let mut vm = new_storage_test_vm("https://performance-navigation-observer.test/");

    let setup = vm
        .eval(
            r#"
            (() => {
              globalThis.__navigationObserverRecords = [];
              globalThis.__navigationObserver = new PerformanceObserver((list) => {
                globalThis.__navigationObserverListProbe = {
                  instance: list instanceof PerformanceObserverEntryList,
                  tag: Object.prototype.toString.call(list),
                  keys: Object.keys(list).join(","),
                  ownSlots: Object.getOwnPropertyNames(list)
                    .filter(name => name.startsWith("__moliPerformanceEntryList"))
                    .sort(),
                  all: list.getEntries().length,
                  byType: list.getEntriesByType("navigation").length,
                  byName: list.getEntriesByName(location.href, "navigation").length,
                  missing: list.getEntriesByType("mark").length
                };
                for (const entry of list.getEntries()) {
                  globalThis.__navigationObserverRecords.push({
                    entryType: entry.entryType,
                    durationPositive: entry.duration > 0
                  });
                }
              });
              globalThis.__navigationObserver.observe({ entryTypes: ["navigation"] });
              return globalThis.__navigationObserver.takeRecords().length;
            })()
            "#,
        )
        .expect("navigation observer setup should evaluate");
    assert_eq!(setup, "0");

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("DOMContentLoaded should update navigation timing");
    vm.dispatch_window_load_event()
        .expect("load should notify navigation observer");

    let records = vm
        .eval(
            r#"
            (() => {
              const records = globalThis.__navigationObserverRecords;
              return JSON.stringify({
                length: records.length,
                entryType: records[0] && records[0].entryType,
                durationPositive: records[0] && records[0].durationPositive,
                list: globalThis.__navigationObserverListProbe
              });
            })()
            "#,
        )
        .expect("navigation observer records should evaluate");

    assert_eq!(
        records,
        r#"{"length":1,"entryType":"navigation","durationPositive":true,"list":{"instance":true,"tag":"[object PerformanceObserverEntryList]","keys":"","ownSlots":[],"all":1,"byType":1,"byName":1,"missing":0}}"#
    );
}

#[test]
fn performance_navigation_lifecycle_timestamps_are_write_once_per_navigation() {
    let mut vm = new_storage_test_vm("https://performance-navigation-write-once.test/");

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("first DOMContentLoaded should update navigation timing");
    vm.dispatch_window_load_event()
        .expect("first load should update navigation timing");
    vm.eval(
        r#"
        globalThis.__initialNavigationLifecycleTiming = (() => {
          const navigation = performance.getEntriesByType("navigation")[0];
          return [
            navigation.domInteractive,
            navigation.domContentLoadedEventStart,
            navigation.domContentLoadedEventEnd,
            navigation.domComplete,
            navigation.loadEventStart,
            navigation.loadEventEnd
          ];
        })();
        "#,
    )
    .expect("initial navigation lifecycle timing should be captured");

    vm.dispatch_document_lifecycle_event("DOMContentLoaded")
        .expect("repeated DOMContentLoaded should remain dispatchable");
    vm.dispatch_window_load_event()
        .expect("repeated load should remain dispatchable");

    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const navigation = performance.getEntriesByType("navigation")[0];
              const current = [
                navigation.domInteractive,
                navigation.domContentLoadedEventStart,
                navigation.domContentLoadedEventEnd,
                navigation.domComplete,
                navigation.loadEventStart,
                navigation.loadEventEnd
              ];
              return current.every(
                (value, index) =>
                  value === globalThis.__initialNavigationLifecycleTiming[index]
              );
            })()
            "#,
        )
        .expect("repeated navigation lifecycle timing should be compared"),
        "true"
    );
}

#[test]
fn performance_navigation_json_uses_native_slots_and_a_shared_method() {
    let mut vm = new_storage_html_test_vm("https://performance-navigation-serialization.test/");
    let result = vm.eval(r##"
        (() => {
            const nav = performance.navigation;
            const d = Object.getOwnPropertyDescriptor(PerformanceNavigation.prototype, 'toJSON');
            if (!d || !d.enumerable || !d.configurable || !d.writable ||
                d.value.length !== 0 || Object.hasOwn(nav, 'toJSON')) return 'descriptor';
            const first = nav.toJSON();
            if (first.type !== nav.type || first.redirectCount !== nav.redirectCount) return 'initial snapshot';
            try { d.value.call({}); return 'invalid call'; }
            catch (e) { if (!(e instanceof TypeError)) return e.name; }
            for (const name of ['type', 'redirectCount']) {
                Object.defineProperty(nav, name, {get() { throw new Error('shadow ' + name); }});
            }
            const second = d.value.call(nav);
            if (first === second || Object.keys(second).join(',') !== 'type,redirectCount' ||
                first.type !== second.type || first.redirectCount !== second.redirectCount) return 'snapshot';
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn structured_clone_rejects_nested_mark_and_measure_wrappers() {
    let mut vm = new_parsed_test_vm(
        "https://timing-entry-nested-clone.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const mark = performance.mark('cloned-mark');
  const measure = performance.measure('cloned-measure');
  const detached = new PerformanceMark('detached');
  return [mark, measure, detached].map(entry => {
    try {
      structuredClone({ inside: [entry] });
      return 'copied';
    } catch (error) {
      return error.name;
    }
  }).join('|');
})()
"#,
        )
        .expect("reject performance entries nested inside structured clone graphs");
    assert_eq!(result, "DataCloneError|DataCloneError|DataCloneError");
}

#[test]
fn legacy_timing_serializes_native_values_and_rejects_unrelated_receivers() {
    let mut vm = new_storage_html_test_vm("https://timing-native-attributes.test/");
    let result = vm.eval(r##"
        (() => {
            const t = performance.timing;
            const json = t.toJSON();
            const keys = Object.keys(json);
            if (keys.length !== 21 || Object.keys(t).length) return 'fields';
            for (const name of keys) {
              const d = Object.getOwnPropertyDescriptor(PerformanceTiming.prototype, name);
              if (!d?.enumerable || !d.configurable || d.set || d.get.call(t) !== json[name]) return name;
              try { d.get.call({}); return 'brand'; }
              catch (e) { if (!(e instanceof TypeError)) return e.name; }
            }
            const start = json.navigationStart;
            Object.defineProperty(t, 'navigationStart', {configurable:true, get() { throw new Error('override'); }});
            try {
              const snapshot = t.toJSON();
              if (snapshot === json || snapshot.navigationStart !== start) return 'snapshot';
              return Object.getOwnPropertyDescriptor(PerformanceTiming.prototype, 'navigationStart')
                         .get.call(t) === start ? 'ok' : 'getter';
            } finally {
              delete t.navigationStart;
            }
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn event_counts_check_receivers_before_converting_keys_or_invoking_callbacks() {
    let mut vm = new_parsed_test_vm(
        "https://event-counts-receivers.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    let result = vm.eval(r#"(() => {
        const other = document.querySelector('iframe').contentWindow;
        const counts = other.performance.eventCounts;
        const proto = EventCounts.prototype;
        const size = Object.getOwnPropertyDescriptor(proto, 'size').get;
        let calls = 0;
        const key = {toString() { calls++; return 'click'; }};
        for (const method of [size, proto.get, proto.has, proto.keys, proto.values, proto.entries, proto.forEach]) {
          for (const receiver of [{}, Object.create(proto), new Proxy(counts, {})]) {
            try {
              method.call(receiver, method === proto.forEach ? () => { calls++; } : key);
              return method.name + '/accepted';
            } catch (e) {
              if (!(e instanceof TypeError)) return method.name + '/' + e.name;
            }
          }
        }
        if (calls) return 'side effect';
        Object.setPrototypeOf(counts, null);
        if (!proto.has.call(counts, key) || calls !== 1 || proto.get.call(counts, 'click') !== 0) return 'key';
        let n = 0;
        proto.forEach.call(counts, (value, name, owner) => { if (owner === counts) n++; });
        return n > 0 && n === size.call(counts) && n === [...proto.entries.call(counts)].length ? 'ok' : 'iteration';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}
