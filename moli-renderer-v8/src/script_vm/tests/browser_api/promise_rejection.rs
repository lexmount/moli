use super::*;

use crate::{
    runtime::{PageSelectedTaskTestSelector, PageVmTaskExecutorTestHarness},
    v8_execution_watchdog::{V8ExecutionWatchdog, V8ExecutionWatchdogKind},
};
use std::time::Duration;

async fn assert_promise_rejection_task_times_out(
    vm: &mut PageVmTaskExecutorTestHarness,
    loader: &ResourceRequestClient,
) {
    let _budget = V8ExecutionWatchdog::override_timeout_for_test(
        V8ExecutionWatchdogKind::LifecycleEvent,
        Duration::from_millis(500),
    );
    let error = vm
        .run_selected_task_executor_turn(
            PageSelectedTaskTestSelector::DomManipulation(
                PageDomManipulationTestFamily::PromiseRejection,
            ),
            loader,
        )
        .await
        .expect_err("slow promise rejection listener should be terminated");
    assert_eq!(
        error.to_string(),
        "promise rejection notification exceeded 500ms and was terminated"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn unhandled_rejection_watchdog_aborts_batch_and_allows_later_tasks() {
    let (mut vm, loader) = new_promise_rejection_test_page("https://rejection-watchdog.test/");
    vm.eval(
        r#"
globalThis.rejectionNotifications = [];
addEventListener("unhandledrejection", event => {
  event.preventDefault();
  rejectionNotifications.push(event.reason);
  if (event.reason === "slow") {
    // Bound the test's runtime even if the watchdog is missing.
    const until = Date.now() + 2000;
    while (Date.now() < until) {}
  }
});
Promise.reject("slow");
globalThis.skipped = Promise.reject("skipped");
"#,
    )
    .unwrap();
    assert_promise_rejection_task_times_out(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("JSON.stringify(rejectionNotifications)").unwrap(),
        r#"["slow"]"#
    );

    vm.eval("skipped.catch(() => {})").unwrap();
    assert!(
        !run_window_promise_rejection_task_for_test(&mut vm, &loader).await,
        "a skipped notification must not queue rejectionhandled"
    );

    vm.eval("Promise.reject('next')").unwrap();
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert_eq!(
        vm.eval("JSON.stringify(rejectionNotifications)").unwrap(),
        r#"["slow","next"]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn rejectionhandled_watchdog_allows_later_tasks() {
    let (mut vm, loader) = new_promise_rejection_test_page("https://handled-watchdog.test/");
    vm.eval(
        r#"
globalThis.handledNotifications = [];
onunhandledrejection = event => event.preventDefault();
onrejectionhandled = event => {
  handledNotifications.push(event.reason);
  if (event.reason === "slow") {
    const until = Date.now() + 2000;
    while (Date.now() < until) {}
  }
};
globalThis.late = Promise.reject("slow");
"#,
    )
    .unwrap();
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    vm.eval("late.catch(() => {})").unwrap();
    assert_promise_rejection_task_times_out(&mut vm, &loader).await;
    assert_eq!(
        vm.eval("JSON.stringify(handledNotifications)").unwrap(),
        r#"["slow"]"#
    );

    vm.eval("globalThis.nextRejection = Promise.reject('next')")
        .unwrap();
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    vm.eval("nextRejection.catch(() => {})").unwrap();
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert_eq!(
        vm.eval("JSON.stringify(handledNotifications)").unwrap(),
        r#"["slow","next"]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn rejection_notification_rechecks_handlers_added_by_an_earlier_notification() {
    let (mut vm, loader) =
        new_promise_rejection_test_page("https://promise-notification-batch.test/");
    vm.eval(
        r#"
        globalThis.__notifications = [];
        const first = Promise.reject('first');
        const second = Promise.reject('second');
        onunhandledrejection = event => {
            __notifications.push(event.reason);
            event.preventDefault();
            if (event.promise === first) second.catch(() => {});
        };
        onrejectionhandled = () => __notifications.push('rejectionhandled');
    "#,
    )
    .unwrap();
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert!(!run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert_eq!(
        vm.eval("JSON.stringify(__notifications)").unwrap(),
        r#"["first"]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn main_window_unhandled_rejection_dispatches_to_main_window() {
    let (mut vm, loader) = new_promise_rejection_test_page("https://main-promise-rejection.test/");

    vm.eval(
        r#"
globalThis.__mainPromiseRejections = [];
addEventListener("unhandledrejection", event => {
  __mainPromiseRejections.push(String(event.reason));
  event.preventDefault();
});
Promise.reject("main-owned");
"#,
    )
    .expect("main Window rejection setup should evaluate");
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);

    assert_eq!(
        vm.eval("JSON.stringify(__mainPromiseRejections)")
            .expect("main Window rejection result should evaluate"),
        r#"["main-owned"]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn handler_added_during_unhandled_rejection_does_not_dispatch_rejectionhandled() {
    let (mut vm, loader) =
        new_promise_rejection_test_page("https://handled-during-notification.test/");

    vm.eval(
        r#"
globalThis.__handledDuringNotificationEvents = [];
const reason = new Error("handled-during-notification");
const rejected = Promise.reject(reason);
onunhandledrejection = event => {
  __handledDuringNotificationEvents.push(event.type);
  event.preventDefault();
  rejected.catch(value => {
    __handledDuringNotificationEvents.push(value === reason ? "handler" : "wrong-reason");
  });
};
onrejectionhandled = event => {
  __handledDuringNotificationEvents.push(event.type);
};
"#,
    )
    .expect("rejection handled during notification setup should evaluate");
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);

    assert_eq!(
        vm.eval("JSON.stringify(__handledDuringNotificationEvents)")
            .expect("rejection handled during notification result should evaluate"),
        r#"["unhandledrejection","handler"]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn universal_isolated_world_rejection_uses_its_registry_backed_realm() {
    let (mut vm, loader) =
        new_promise_rejection_test_page("https://isolated-promise-rejection.test/");
    let context_id = vm
        .create_isolated_world("promise-rejection-universal", true)
        .expect("universal isolated world should be created");

    vm.eval_in_isolated_context(
        context_id,
        r#"
globalThis.__isolatedPromiseRejections = [];
addEventListener("unhandledrejection", event => {
  __isolatedPromiseRejections.push(String(event.reason));
  event.preventDefault();
});
Promise.reject("isolated-owned");
"queued"
"#,
    )
    .expect("isolated rejection setup should evaluate");
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);

    assert_eq!(
        vm.eval_in_isolated_context(context_id, "JSON.stringify(__isolatedPromiseRejections)",)
            .expect("isolated rejection result should evaluate"),
        r#"["isolated-owned"]"#,
        "strict binding must restore the isolated realm and its Universal registry policy"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn window_rejection_properties_follow_the_promise_world() {
    let (mut vm, loader) = new_promise_rejection_test_page("https://rejection-worlds.test/");
    let isolated = vm
        .create_isolated_world("rejection-properties", false)
        .unwrap();
    let setup = r#"
window.notifications = [];
window.onunhandledrejection = window.onrejectionhandled = event => {
  notifications.push([event.type, event.reason, event.promise === window.rejected]);
  event.preventDefault();
};
true
"#;
    vm.eval(setup).unwrap();
    vm.eval_in_isolated_context(isolated, setup).unwrap();

    for in_isolated_world in [true, false] {
        let run = |vm: &mut PageVmTaskExecutorTestHarness, script: &str| {
            if in_isolated_world {
                vm.eval_in_isolated_context(isolated, script)
            } else {
                vm.eval(script)
            }
            .unwrap()
        };
        run(&mut vm, "window.rejected = Promise.reject('probe'); true");
        assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
        run(&mut vm, "window.rejected.catch(() => {}); true");
        assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);

        let drain = "JSON.stringify(notifications.splice(0))";
        let expected = r#"[["unhandledrejection","probe",true],["rejectionhandled","probe",true]]"#;
        assert_eq!(
            vm.eval(drain).unwrap(),
            if in_isolated_world { "[]" } else { expected }
        );
        assert_eq!(
            vm.eval_in_isolated_context(isolated, drain).unwrap(),
            if in_isolated_world { expected } else { "[]" }
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn live_child_unhandled_rejection_dispatches_only_to_child_window() {
    let (mut vm, loader) = new_promise_rejection_test_page("https://child-promise-rejection.test/");

    vm.eval(
        r#"
globalThis.__parentPromiseRejections = [];
addEventListener("unhandledrejection", event => {
  __parentPromiseRejections.push(String(event.reason));
  event.preventDefault();
});

const root = document.documentElement ||
  document.appendChild(document.createElement("html"));
const body = document.body || root.appendChild(document.createElement("body"));
const frame = document.createElement("iframe");
body.appendChild(frame);
globalThis.__promiseRejectionChild = frame.contentWindow;
__promiseRejectionChild.eval(`
  globalThis.__childPromiseRejections = [];
  addEventListener("unhandledrejection", event => {
    __childPromiseRejections.push(String(event.reason));
    event.preventDefault();
  });
  Promise.reject("child-owned");
`);
"#,
    )
    .expect("live child rejection setup should evaluate");
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);

    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
  parent: __parentPromiseRejections,
  child: __promiseRejectionChild.__childPromiseRejections
})"#,
        )
        .expect("live child rejection result should evaluate"),
        r#"{"parent":[],"child":["child-owned"]}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn live_child_rejectionhandled_dispatches_only_to_child_window() {
    let (mut vm, loader) = new_promise_rejection_test_page("https://child-rejection-handled.test/");

    vm.eval(
        r#"
globalThis.__parentPromiseEvents = [];
for (const type of ["unhandledrejection", "rejectionhandled"]) {
  addEventListener(type, event => {
    __parentPromiseEvents.push(type);
    event.preventDefault();
  });
}

const root = document.documentElement ||
  document.appendChild(document.createElement("html"));
const body = document.body || root.appendChild(document.createElement("body"));
const frame = document.createElement("iframe");
body.appendChild(frame);
globalThis.__promiseHandledChild = frame.contentWindow;
__promiseHandledChild.eval(`
  globalThis.__childPromiseEvents = [];
  for (const type of ["unhandledrejection", "rejectionhandled"]) {
    addEventListener(type, event => {
      __childPromiseEvents.push(type);
      event.preventDefault();
    });
  }
  globalThis.__lateHandledPromise = Promise.reject("late-child");
`);
"#,
    )
    .expect("live child late-handler setup should evaluate");
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    vm.eval(r#"__promiseHandledChild.__lateHandledPromise.catch(() => {})"#)
        .expect("parent realm should be able to attach the live child rejection handler");
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);

    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
  parent: __parentPromiseEvents,
  child: __promiseHandledChild.__childPromiseEvents
})"#,
        )
        .expect("live child rejectionhandled result should evaluate"),
        r#"{"parent":[],"child":["unhandledrejection","rejectionhandled"]}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn detached_child_late_handler_does_not_dispatch_rejectionhandled_to_parent_window() {
    let (mut vm, loader) =
        new_promise_rejection_test_page("https://detached-rejection-handled.test/");

    vm.eval(
        r#"
globalThis.__parentPromiseEvents = [];
for (const type of ["unhandledrejection", "rejectionhandled"]) {
  addEventListener(type, event => {
    __parentPromiseEvents.push(type);
    event.preventDefault();
  });
}

const root = document.documentElement ||
  document.appendChild(document.createElement("html"));
const body = document.body || root.appendChild(document.createElement("body"));
globalThis.__lateHandlerFrame = document.createElement("iframe");
body.appendChild(__lateHandlerFrame);
globalThis.__lateHandlerChild = __lateHandlerFrame.contentWindow;
__lateHandlerChild.eval(`
  globalThis.__childPromiseEvents = [];
  for (const type of ["unhandledrejection", "rejectionhandled"]) {
    addEventListener(type, event => {
      __childPromiseEvents.push(type);
      event.preventDefault();
    });
  }
  globalThis.__lateHandledPromise = Promise.reject("detached-late-child");
  globalThis.__queuedHandledPromise = Promise.reject("queued-late-child");
`);
"#,
    )
    .expect("detached child late-handler setup should evaluate");
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    vm.eval("__lateHandlerChild.__queuedHandledPromise.catch(() => {})")
        .expect("live child handler should queue a rejectionhandled task");
    vm.eval("__lateHandlerFrame.remove()")
        .expect("child frame removal should evaluate");
    vm.eval("__lateHandlerChild.__lateHandledPromise.catch(() => {})")
        .expect("parent realm should be able to attach the detached child rejection handler");
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert!(!run_window_promise_rejection_task_for_test(&mut vm, &loader).await);

    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
  parent: __parentPromiseEvents,
  child: __lateHandlerChild.__childPromiseEvents
})"#,
        )
        .expect("detached child rejectionhandled result should evaluate"),
        r#"{"parent":[],"child":["unhandledrejection","unhandledrejection"]}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn detached_child_dynamic_import_rejection_is_not_reported_to_parent_window() {
    let (mut vm, loader) =
        new_promise_rejection_test_page("https://inactive-import-rejection.test/");

    let promise_shape = vm
        .eval(
            r#"
(() => {
  globalThis.__parentPromiseRejections = [];
  addEventListener("unhandledrejection", event => {
    __parentPromiseRejections.push(String(event.reason));
    event.preventDefault();
  });

  const root = document.documentElement ||
    document.appendChild(document.createElement("html"));
  const body = document.body || root.appendChild(document.createElement("body"));
  const frame = document.createElement("iframe");
  body.appendChild(frame);
  const child = frame.contentWindow;
  child.eval(`
    globalThis.__inactivePromiseRejections = [];
    addEventListener("unhandledrejection", event => {
      __inactivePromiseRejections.push(String(event.reason));
      event.preventDefault();
    });
  `);
  frame.remove();

  globalThis.__inactiveImportChild = child;
  globalThis.__inactiveImportPromise = child.eval("import('foobar')");
  return String(
    __inactiveImportPromise !== null &&
    typeof __inactiveImportPromise.then === "function"
  );
})()
"#,
        )
        .expect("detached child dynamic import should return without throwing");
    assert_eq!(promise_shape, "true");

    assert!(!run_window_promise_rejection_task_for_test(&mut vm, &loader).await);

    assert_eq!(
        vm.eval(
            r#"JSON.stringify({
  parent: __parentPromiseRejections,
  child: __inactiveImportChild.__inactivePromiseRejections
})"#,
        )
        .expect("detached child rejection result should evaluate"),
        r#"{"parent":[],"child":[]}"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn promise_rejections_share_dom_fifo_and_checkpoint_at_task_end() {
    let (mut vm, loader) = new_promise_rejection_test_page("https://rejection-task-order.test/");
    vm.eval(
        r#"
globalThis.rejectionOrder = [];
globalThis.receiver = new BroadcastChannel("rejection-task-order");
globalThis.sender = new BroadcastChannel("rejection-task-order");
receiver.onmessage = event => rejectionOrder.push(event.data);
onunhandledrejection = event => {
  rejectionOrder.push("unhandled:" + event.reason);
  queueMicrotask(() => rejectionOrder.push("listener-microtask"));
  event.preventDefault();
};
onrejectionhandled = event => {
  rejectionOrder.push("handled:" + event.reason);
};
sender.postMessage("before");
globalThis.late = Promise.reject("late");
globalThis.beforeDispatch = Promise.reject("before-dispatch");
const beforeCheckpoint = Promise.reject("before-checkpoint");
queueMicrotask(() => beforeCheckpoint.catch(() => {}));
"#,
    )
    .unwrap();

    vm.eval("beforeDispatch.catch(() => {}); sender.postMessage('after')")
        .unwrap();
    assert_eq!(vm.eval("rejectionOrder.join('|')").unwrap(), "");
    assert!(!run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    vm.apply_pending_broadcast_channel_delivery_tasks(&loader, 1)
        .await
        .unwrap();
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert_eq!(
        vm.eval("rejectionOrder.join('|')").unwrap(),
        "before|unhandled:late|listener-microtask"
    );

    vm.eval("late.catch(() => rejectionOrder.push('catch'))")
        .unwrap();
    assert_eq!(vm.eval("rejectionOrder.at(-1)").unwrap(), "catch");
    assert!(!run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    vm.apply_pending_broadcast_channel_delivery_tasks(&loader, 1)
        .await
        .unwrap();
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert_eq!(
        vm.eval("rejectionOrder.join('|')").unwrap(),
        "before|unhandled:late|listener-microtask|catch|after|handled:late"
    );
    assert!(!run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
}

#[tokio::test(flavor = "current_thread")]
async fn queued_rejection_notifications_follow_the_window_across_document_open() {
    let (mut vm, loader) = new_promise_rejection_test_page("https://rejection-document-open.test/");
    vm.eval(
        r#"
globalThis.rejected = Promise.reject(new Error("preserved"));
globalThis.events = [];
"#,
    )
    .unwrap();
    vm.eval(
        r#"
document.open();
document.write("<p>first reset</p>");
document.close();
onunhandledrejection = event => {
  events.push([event.type, event.promise === rejected, event.reason.message]);
  event.preventDefault();
};
"#,
    )
    .unwrap();

    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    vm.eval("rejected.catch(() => {})").unwrap();
    vm.eval(
        r#"
document.open();
document.write("<p>second reset</p>");
document.close();
onrejectionhandled = event => {
  events.push([event.type, event.promise === rejected, event.reason.message]);
};
"#,
    )
    .unwrap();

    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["unhandledrejection",true,"preserved"],["rejectionhandled",true,"preserved"]]"#
    );
}

#[tokio::test(flavor = "current_thread")]
async fn handler_added_by_an_earlier_dom_task_suppresses_rejection_notification() {
    let (mut vm, loader) = new_promise_rejection_test_page("https://promise-late-task.test/");
    vm.eval(
        r#"
      globalThis.events = [];
      globalThis.receiver = new BroadcastChannel('promise-handler-task');
      globalThis.sender = new BroadcastChannel('promise-handler-task');
      receiver.onmessage = () => {
        events.push('task');
        rejected.catch(() => events.push('handler'));
      };
      onunhandledrejection = event => { events.push(event.type); event.preventDefault(); };
      onrejectionhandled = event => events.push(event.type);
      globalThis.rejected = Promise.reject('handled before notification');
      sender.postMessage('attach');
    "#,
    )
    .unwrap();
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::BroadcastChannel,
            &loader,
        )
        .await
        .unwrap()
    );
    assert!(run_window_promise_rejection_task_for_test(&mut vm, &loader).await);
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"["task","handler"]"#
    );
    assert!(!vm.has_ready_dom_manipulation_family_for_test(
        PageDomManipulationTestFamily::PromiseRejection
    ));
}
