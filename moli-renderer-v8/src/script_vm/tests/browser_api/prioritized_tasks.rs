use super::service_worker_drain::drain_service_worker_test_turn;
use super::*;

const PROBE: &str = include_str!("prioritized_tasks.js");

#[tokio::test]
async fn scheduler_facade_runs_tasks_in_queue_order_and_yields_in_window_and_worker() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (mut vm, runtime) = new_service_worker_page_test_vm_with_loader_and_browser_context_runtime(
        "https://prioritized-tasks.test/",
        &loader,
    );
    vm.eval(&format!(
        r#"
{PROBE}
(async () => {{
    const code = '(' + probeScheduler.toString() + ')().then('
        + 'value => postMessage(value), error => postMessage({{failed: String(error)}}));';
    const url = URL.createObjectURL(new Blob([code], {{type: 'text/javascript'}}));
    const worker = new Worker(url);
    try {{
        const workerResult = new Promise((resolve, reject) => {{
            worker.onmessage = event => resolve(event.data);
            worker.onerror = event => reject(new Error(event.message));
        }});
        return {{window: await probeScheduler(), worker: await workerResult}};
    }} finally {{
        worker.terminate();
        URL.revokeObjectURL(url);
    }}
}})().then(
    result => globalThis.schedulingResult = result,
    error => globalThis.schedulingResult = String(error)
);
"#
    ))
    .expect("scheduling probe should start");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while vm
            .eval("globalThis.schedulingResult !== undefined")
            .unwrap()
            != "true"
        {
            drain_service_worker_test_turn(&mut vm, &runtime, &loader).await;
        }
    })
    .await
    .expect("scheduling probe should settle");

    let json = vm.eval("JSON.stringify(schedulingResult)").unwrap();
    let result: serde_json::Value = serde_json::from_str(&json).unwrap();
    let expected = serde_json::json!({
        "exposed": {
            "scheduler": "object",
            "Scheduler": "function",
            "TaskController": "function",
            "TaskSignal": "function",
            "TaskPriorityChangeEvent": "function",
        },
        "shape": {
            "stable": true,
            "instance": true,
            "controllerParent": true,
            "signalParent": true,
            "eventParent": true,
            "schedulerMembers": ["postTask", "yield", "constructor"],
            "controllerMembers": ["setPriority", "constructor"],
            "signalMembers": ["priority", "onprioritychange", "constructor"],
            "eventMembers": ["previousPriority", "constructor"],
        },
        "replaceable": {
            "assigned": true,
            "configurable": true,
            "enumerable": true,
            "writable": true,
            "restored": true,
        },
        "eventInit": {
            "type": "custom",
            "previous": "background",
            "bubbles": true,
            "trusted": false,
        },
        "order": [
            "background", "timer", "dynamic", "blocking", "microtask", "blocking-peer", "visible",
            "continuation",
        ],
        "yieldOrder": ["started", "peer", "resumed"],
        "change": [["prioritychange", "background", "user-blocking", true, true, true]],
        "composite": {
            "priority": "background",
            "changed": ["user-visible"],
            "aborted": true,
            "reason": "composite abort",
        },
        "returned": 42,
        "canceled": {"reason": "canceled"},
        "cancelYield": {
            "task": {"reason": "stopped continuation"},
            "continuation": {"reason": "stopped continuation"},
        },
        "inheritedAbort": {"afterAwait": true, "afterYield": true, "alreadyAborted": true},
        "invalid": {
            "badDelay": "reject:TypeError",
            "notCallable": "reject:TypeError",
            "illegalReceiver": "reject:TypeError",
        },
    });
    for realm in ["window", "worker"] {
        let observations = &result[realm];
        for (property, value) in expected.as_object().unwrap() {
            assert_eq!(&observations[property], value, "{realm}: {result}");
        }
        let mut interface_names = vec![
            "TaskSignal",
            "TaskPriorityChangeEvent",
            "TaskController",
            "Scheduler",
        ];
        if realm == "window" {
            interface_names.push("scheduler");
            assert_eq!(observations["foreignYield"], true, "{realm}: {result}");
        }
        assert_eq!(
            observations["orderedGlobals"],
            serde_json::json!(interface_names),
            "{realm}: {result}"
        );
        assert_eq!(
            observations["schedulerDescriptor"],
            serde_json::json!({
                "depth": if realm == "window" { 0 } else { 2 },
                "get": "function",
                "set": "function",
                "enumerable": true,
                "configurable": true,
            }),
            "{realm}: {result}",
        );
    }
}
