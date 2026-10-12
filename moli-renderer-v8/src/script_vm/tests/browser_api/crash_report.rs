use super::*;

use crate::runtime::{PageSelectedTaskTestSelector, PageVmTaskExecutorTestHarness};

async fn initialize_buffer(
    page: &mut PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) {
    assert!(
        page.run_one_exact_selected_page_task_executor_turn(
            PageSelectedTaskTestSelector::DomManipulation(
                PageDomManipulationTestFamily::CrashReportInitialization
            ),
            loader,
        )
        .await
        .unwrap()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn crash_report_initialization_is_single_use_and_waits_for_a_dom_task() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_page_task_executor_test_vm_with_loader("https://report.test/", &loader);
    vm.eval(
        r#"
        const report = crashReport;
        const seen = [];
        function check(promise) {
          promise.then(v => seen.push(String(v)), e => seen.push(e.name));
        }
        function attempt(fn) {
          try { fn(); return 'ok'; } catch (e) { return e.name; }
        }
        seen.push(report === crashReport, report instanceof CrashReportContext,
                  attempt(() => new CrashReportContext()),
                  attempt(() => report.delete("missing")));
        const poison = { valueOf() { seen.push("converted"); } };
        check(report.initialize.call({}, poison));
        check(report.initialize());
        check(report.initialize(5 * 1024 * 1024 + 1));
        check(report.initialize(9));
        check(report.initialize(9));
        Promise.resolve().then(() => seen.push(attempt(() => report.set("a", "a"))));
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("seen.join()").unwrap(),
        "true,true,TypeError,InvalidStateError,TypeError,TypeError,NotAllowedError,InvalidStateError,InvalidStateError"
    );
    initialize_buffer(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("seen.at(-1) + ',' + attempt(() => report.set('a', 'a'))")
            .unwrap(),
        "undefined,ok"
    );
    vm.eval("check(report.initialize(0))").unwrap();
    assert_eq!(vm.eval("seen.at(-1)").unwrap(), "InvalidStateError");
}

#[tokio::test(flavor = "current_thread")]
async fn crash_report_counts_utf8_json_bytes_and_frees_deleted_keys() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_page_task_executor_test_vm_with_loader("https://report.test/", &loader);
    vm.eval("crashReport.initialize(17)").unwrap();
    initialize_buffer(&mut vm, &loader).await;
    // A one-byte key, JSON punctuation, a 3-byte character, an escaped
    // newline and a 4-byte character fill the entire 17-byte buffer.
    vm.eval(r#"crashReport.set('a', '中\n😀')"#).unwrap();
    let snapshot = |page: &PageVmTaskExecutorTestHarness| {
        let host = page._context_host.borrow();
        assert_eq!(host.crash_reports.len(), 1);
        host.crash_reports.values().next().unwrap().bytes.clone()
    };
    assert_eq!(snapshot(&vm), r#"{"a":"中\n😀"}"#.as_bytes());
    assert_eq!(
        vm.eval(
            r#"
      (() => {
        try { crashReport.set('a', '中\n😀!'); }
        catch (e) { return e.name; }
      })()
    "#
        )
        .unwrap(),
        "NotAllowedError"
    );
    assert_eq!(snapshot(&vm), r#"{"a":"中\n😀"}"#.as_bytes());
    // A failed replacement removes the key from the map. It does not
    // publish the new contents until a successful modification.
    vm.eval(r#"crashReport.set('b', '\ud800')"#).unwrap();
    assert_eq!(snapshot(&vm), br#"{"b":"\ud800"}"#);
    vm.eval(
        r#"
      crashReport.set('b', 'b');
      crashReport.set('c', 'c');
      crashReport.delete('b');
      crashReport.set('d', 'd');
    "#,
    )
    .unwrap();
    assert_eq!(snapshot(&vm), br#"{"c":"c","d":"d"}"#);
    vm.eval(
        r#"
        for (const [key, value] of [['x'.repeat(100), ''], ['c', 'x'.repeat(100)]]) {
          try { crashReport.set(key, value); throw new Error('expected an oversized entry'); }
          catch (e) { if (e.name !== 'NotAllowedError') throw e; }
        }
        crashReport.delete('d');
    "#,
    )
    .unwrap();
    assert_eq!(snapshot(&vm), b"{}");
}

#[tokio::test(flavor = "current_thread")]
async fn crash_report_is_bound_to_the_original_window_across_iframe_removal() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://report.test/",
        "<body><iframe></iframe>",
        &loader,
    );
    assert_eq!(
        vm.eval(
            r#"
        const frame = document.querySelector('iframe');
        const child = frame.contentWindow;
        const report = child.crashReport;
        const Exception = child.DOMException;
        const get = Object.getOwnPropertyDescriptor(window, 'crashReport').get;
        const init = CrashReportContext.prototype.initialize.call(report, 9);
        [init instanceof Promise, get.call(child) === report, report !== crashReport,
         report instanceof child.CrashReportContext, report instanceof CrashReportContext].join()
    "#
        )
        .unwrap(),
        "true,true,true,true,false"
    );
    initialize_buffer(&mut vm, &loader).await;
    assert_eq!(vm.eval(r#"
        report.set('a', 'a');
        function run(fn) {
          try { fn(); } catch (e) { return e instanceof Exception && e.name === 'InvalidStateError'; }
        }
        const removedDuringConversion = run(() => report.set("a", {toString() {
          frame.remove();
          return "b";
        }}));
        [removedDuringConversion, child.crashReport === null,
         run(() => report.delete("a"))].join()
    "#).unwrap(), "true,true,true");
    assert!(vm._context_host.borrow().crash_reports.is_empty());
}

#[tokio::test(flavor = "current_thread")]
async fn crash_report_drops_pending_initialization_when_the_window_retires() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://report.test/",
        "<body><iframe></iframe>",
        &loader,
    );
    vm.eval(
        r#"
        const frame = document.querySelector('iframe');
        const done = [];
        frame.contentWindow.crashReport.initialize(32).then(() => done.push('child'));
        frame.remove();
        crashReport.initialize(32).then(() => done.push('parent'));
    "#,
    )
    .unwrap();
    initialize_buffer(&mut vm, &loader).await;
    assert_eq!(vm.eval("done.join()").unwrap(), "");
    initialize_buffer(&mut vm, &loader).await;
    assert_eq!(vm.eval("done.join()").unwrap(), "parent");
    assert_eq!(vm._context_host.borrow().crash_reports.len(), 1);
}
