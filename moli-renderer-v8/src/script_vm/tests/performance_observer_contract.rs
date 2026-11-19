use super::*;

#[test]
fn observer_take_records_preserves_enqueue_order_for_backdated_measurements() {
    let mut vm = new_parsed_test_vm(
        "https://observer-drain-entry-order.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const observer = new PerformanceObserver(() => {});
  observer.observe({entryTypes: ['mark', 'measure']});
  const mark = performance.mark('queued-first', {startTime: 7});
  const measure = performance.measure('queued-second', {start: 0, end: 4});
  const entries = observer.takeRecords();
  const pending = observer.takeRecords().length;
  observer.disconnect();
  const timeline = performance.getEntries().filter(e => e === mark || e === measure);
  return [
    entries.length, entries[0] === mark, entries[1] === measure, pending,
    timeline[0] === measure, timeline[1] === mark,
  ].join('|');
})()
"#,
        )
        .expect("distinguish observation order from timeline order");
    assert_eq!(result, "2|true|true|0|true|true");
}

#[test]
fn performance_observer_drop_reporting_preserves_flags_and_callback_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://observer-drops.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        r#"(async () => {{
            const probe = {};
            const realms = [globalThis, document.getElementById('child').contentWindow];
            const checks = [];
            for (let owner=0;owner<2;owner++) for (let callee=0;callee<2;callee++) for (let callback=0;callback<2;callback++)
              checks.push(...await probe(realms[owner],realms[callee],realms[callback],`${{owner}}-${{callee}}-${{callback}}`));
            return {{total:checks.length,failures:checks.filter(row=>!row.passed)}};
        }})()"#,
        include_str!("performance_observer_dropped_entries.js"),
    );
    vm.eval(&format!(
        "({source}).then(result=>globalThis.__dropContract=result,error=>globalThis.__dropContract={{error:String(error)}});"
    ))
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__dropContract)")
            .unwrap(),
        r#"{"total":368,"failures":[]}"#
    );
}

#[test]
fn supported_entry_types_is_a_frozen_same_object_attribute_per_realm() {
    let mut vm = new_parsed_test_vm(
        "https://performance-supported-entry-types-frozen.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
  const key = 'supportedEntryTypes';
  for (const realm of [window, child]) {
    const C = realm.PerformanceObserver;
    const d = Object.getOwnPropertyDescriptor(C, key);
    if (!d.enumerable || !d.configurable || d.set !== undefined || typeof d.get !== 'function')
      return 'descriptor';
    if (d.get.name !== 'get supportedEntryTypes' || d.get.length !== 0) return 'getter';
    const types = C[key];
    if (!Array.isArray(types) || !Object.isFrozen(types) || types !== C[key]) return 'identity';
    if (Object.getPrototypeOf(types) !== realm.Array.prototype) return 'array realm';
    if (d.get.call(null) !== types) return 'static getter';
    if (Reflect.set(C, key, []) || Reflect.set(types, 0, 'changed')) return 'writable';
    if (!types.includes('mark') || !types.includes('measure')) return 'entries';
  }
  return child.PerformanceObserver[key] !== PerformanceObserver[key] ? 'ok' : 'shared array';
})()
"##,
        )
        .expect("expose supported entry types as a frozen observer attribute");
    assert_eq!(result, "ok");
}

#[test]
fn registered_performance_entry_lists_preserve_delivery_order_and_filters() {
    let mut vm = new_storage_page_task_executor_test_vm("https://observer-batch.test/");
    vm.eval(
        r###"
        globalThis.observer = new PerformanceObserver(list => {
            globalThis.batch = list;
            globalThis.listView = new Proxy(list, {});
        });
        observer.observe({entryTypes: ['mark', 'measure']});
        performance.mark('sample', {startTime: 1});
        performance.measure('sample', {start: 2, duration: 3});
        void 0;
    "###,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("typeof globalThis.listView")
            .unwrap(),
        "object"
    );
    register_test_web_api_proxies(&mut vm, &["listView"]);
    let result = vm
        .eval(
            r###"(() => {
        observer.disconnect();
        performance.clearMeasures();
        performance.clearMarks();
        const entries = listView.getEntries();
        if (entries.length !== 2 || entries[0] !== batch.getEntries()[0]) return 'batch';
        if (listView.getEntriesByType('measure')[0] !== entries[1]) return 'measure';
        if (listView.getEntriesByName('sample', 'mark')[0] !== entries[0]) return 'mark';
        if (listView.getEntriesByName('sample').length !== 2) return 'name';
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn performance_observer_delivery_follows_registration_order_after_reobserve() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://performance-observer-registration-order.test/",
    );
    let source = format!(
        "({}).then(result => globalThis.__registrationOrder = result, error => globalThis.__registrationOrder = {{ error: String(error) }});",
        include_str!("../../../tests/fixtures/performance-observer-registration-order.js"),
    );
    vm.eval(&source).expect("queue registered observers");
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__registrationOrder)")
            .unwrap(),
        r#"["second:initial","first:initial","first:reobserved","second:reobserved"]"#,
    );
}

#[test]
fn registered_performance_observers_drain_and_disconnect_the_same_queue() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        globalThis.observer = new PerformanceObserver(() => {});
        void (globalThis.observerView = new Proxy(observer, {}));
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["observerView"]);
    let result = vm
        .eval(
            r###"(() => {
        observerView.observe({type: 'mark'});
        performance.mark('first');
        const batch = observer.takeRecords();
        if (batch.length !== 1 || batch[0].name !== 'first') return 'registration';
        if (observerView.takeRecords().length !== 0) return 'duplicate';
        performance.mark('second');
        if (observerView.takeRecords()[0].name !== 'second') return 'drain';
        observerView.disconnect();
        performance.mark('ignored');
        if (observer.takeRecords().length !== 0) return 'disconnect';
        observer.observe({type: 'mark'});
        performance.mark('third');
        if (observerView.takeRecords()[0].name !== 'third') return 'reobserve';
        observer.disconnect();
        return 'ok';
    })()"###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn performance_observer_delivery_preserves_batches_and_reentrant_registration() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://performance-observer-delivery.test/");
    let source = format!(
        "({}).then(result => globalThis.__performanceDeliveryResult = result, error => globalThis.__performanceDeliveryResult = {{ error: String(error) }});",
        include_str!("../../../tests/fixtures/performance-observer-delivery.js"),
    );
    vm.eval(&source)
        .expect("queue PerformanceObserver delivery");
    assert_eq!(
        vm.eval_after_selected_page_tasks("JSON.stringify(__performanceDeliveryResult)")
            .unwrap(),
        r#"{"batches":[["first","second"],["after-reobserve"]],"taken":["taken-during-callback"],"proxyCalls":2}"#,
    );
}

#[test]
fn performance_observer_options_and_modes_follow_webidl_and_timeline_algorithms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://observer-contract.test/");
    vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        r#"(() => {{
            const probe = {};
            const realms = [globalThis, document.getElementById('child').contentWindow];
            const checks = [];
            for (let owner = 0; owner < 2; owner++) for (let callee = 0; callee < 2; callee++)
                checks.push(...probe(realms[owner], realms[callee], 'window-' + owner + '-' + callee));
            globalThis.__observerContractChecks = checks;
            return checks.length;
        }})()"#,
        include_str!("performance_observer_contract.js"),
    );
    assert_eq!(vm.eval(&source).unwrap(), "358");
    assert_eq!(
        vm.eval("JSON.stringify(__observerContractChecks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn window_performance_observers_are_notified_in_one_task_after_microtasks() {
    let mut vm = new_storage_page_task_executor_test_vm("https://observer-task.test/");
    vm.eval(
        r#"
        globalThis.trace = [];
        new PerformanceObserver(() => {
          trace.push('observer-1');
          Promise.resolve().then(() => trace.push('observer-microtask'));
        }).observe({type: 'mark'});
        new PerformanceObserver(() => trace.push('observer-2')).observe({type: 'mark'});
        performance.mark('before-delivery');
        Promise.resolve().then(() => trace.push('earlier-microtask'));
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("trace.join(',')").unwrap(), "earlier-microtask");
    assert_eq!(run_performance_observer_tasks_for_test(&mut vm).await, 1);
    assert_eq!(
        vm.eval("trace.join(',')").unwrap(),
        "earlier-microtask,observer-1,observer-2,observer-microtask",
    );
}

#[tokio::test(flavor = "current_thread")]
async fn window_performance_observer_notification_survives_document_open() {
    let mut vm = new_storage_page_task_executor_test_vm("https://observer-task.test/");
    vm.eval(
        r#"
        globalThis.observedMarks = [];
        new PerformanceObserver(list => {
          observedMarks.push(...list.getEntries().map(entry => entry.name));
        }).observe({type: 'mark'});
        performance.mark('old-document');
        "#,
    )
    .unwrap();
    vm.eval(
        "document.open(); document.write('<body>replacement</body>'); document.close(); \
         performance.mark('new-document');",
    )
    .unwrap();
    assert_eq!(run_performance_observer_tasks_for_test(&mut vm).await, 1);
    assert_eq!(
        vm.eval("observedMarks.join(',')").unwrap(),
        "old-document,new-document",
    );
}
