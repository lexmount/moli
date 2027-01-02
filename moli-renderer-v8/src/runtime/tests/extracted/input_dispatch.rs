use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn realtime_popup_show_measure_position_and_input_complete_without_capture() {
    let runtime = JsRuntime::initialize();
    runtime
        .renderer_owner_handle()
        .configure_layout_policy(moli_page_types::LayoutPolicy::Realtime)
        .unwrap();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (base_url, ready, release_ready, ready_server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/popup-position-ready",
            "ready",
            "text/plain; charset=utf-8",
        )
        .await;
    let (completion_base_url, completed, release_completed, completion_server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/popup-position-completed",
            "completed",
            "text/plain; charset=utf-8",
        )
        .await;
    let html = include_str!("../../../../tests/fixtures/realtime-popup-position-input.html")
        .replace(
            "__READY_URL__",
            &serde_json::to_string(&format!("{base_url}/popup-position-ready")).unwrap(),
        )
        .replace(
            "__COMPLETED_URL__",
            &serde_json::to_string(&format!("{completion_base_url}/popup-position-completed"))
                .unwrap(),
        );
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse(&format!("{base_url}/page")).unwrap(),
        &html,
    )
    .await;

    // No evaluate, capture, layout-publication helper or manual frame pump is
    // sent before ready. The page's two rAF callbacks reveal and place the
    // previously hidden panel using its own synchronous geometry reads.
    tokio::time::timeout(Duration::from_secs(2), ready)
        .await
        .expect("the page must show, measure and position its panel without a follow-up command")
        .unwrap();
    release_ready.send(()).unwrap();
    ready_server.await.unwrap();

    // The fixture places a 160x48 panel at (100, 4). Pick a point inside
    // that result without asking a selector or geometry getter for a point.
    // An old hidden-panel width of zero would place it at x=260, so a later
    // frame could not rescue the wrong computed position before this click.
    for (event_name, buttons) in [("mousedown", 1), ("mouseup", 0)] {
        let pending = page
            .enqueue_protocol_command(RendererPageCommand::DevTools(
                RendererDevToolsPageCommand::DispatchMouseEventAtPoint {
                    x: 120.0,
                    y: 16.0,
                    event_name: event_name.to_owned(),
                    button: 0,
                    buttons: Some(buttons),
                    click_count: 1,
                    delta_x: 0.0,
                    delta_y: 0.0,
                    pointer: RendererPointerEventProperties::default(),
                    modifiers: 0,
                    intercept_drags: false,
                },
            ))
            .expect("popup pointer command must enqueue");
        let outcome = tokio::time::timeout(Duration::from_secs(2), pending.wait())
            .await
            .expect("popup pointer command must reach its completion ACK")
            .expect("popup pointer command must complete");
        let (completion, _) = outcome.into_completion_and_predecessor();
        let (reply, _, _) = completion.into_parts();
        assert!(
            matches!(reply, RendererPageReply::DevTools(RendererDevToolsPageReply::InputDispatchOutcome(outcome)) if outcome.handled),
            "{event_name} must dispatch through the real Page input route"
        );
    }
    tokio::time::timeout(Duration::from_secs(2), completed)
        .await
        .expect("pointer click and its microtask must finish the business without a repair command")
        .unwrap();
    release_completed.send(()).unwrap();
    completion_server.await.unwrap();

    // This is a stored string created before the completion fetch, not a DOM
    // or computed-style/geometry read that could make the business succeed.
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "window.popupResult".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    let result = mouse_input_json_witness(&reply);
    page.close_async().await.unwrap();
    assert_eq!(
        result,
        serde_json::json!({
            "phase": "closed",
            "frames": 2,
            "events": [
                "hidden-frame",
                "shown-measured-positioned",
                ["mousedown", "choice", 120, 16],
                ["mouseup", "choice", 120, 16],
                ["click", "choice", 120, 16],
                "click-microtask"
            ],
            "anchor": [180, 60, 80, 24],
            "panelSize": [160, 48],
            "placement": [100, 4],
            "selected": "alpha",
            "closed": true
        }),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn realtime_timer_network_and_frame_advance_during_sustained_wheel_input() {
    use futures_util::{StreamExt, stream::FuturesUnordered};

    const IN_FLIGHT: usize = 128;
    let runtime = JsRuntime::initialize();
    runtime
        .renderer_owner_handle()
        .configure_layout_policy(moli_page_types::LayoutPolicy::Realtime)
        .unwrap();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (base_url, mut payload_requested, release_payload, payload_server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/input-fairness-payload",
            "network-ready",
            "text/plain; charset=utf-8",
        )
        .await;
    let (completion_url, mut completed, release_completion, completion_server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/input-fairness-complete",
            "ok",
            "text/plain; charset=utf-8",
        )
        .await;
    let html = include_str!("../../../../tests/fixtures/realtime-input-fairness.html").replace(
        "__COMPLETION_URL__",
        &serde_json::to_string(&format!("{completion_url}/input-fairness-complete")).unwrap(),
    );
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse(&format!("{base_url}/page")).unwrap(),
        &html,
    )
    .await;
    let enqueue_wheel = || {
        page.enqueue_protocol_command(RendererPageCommand::DevTools(
            RendererDevToolsPageCommand::DispatchMouseEventAtPoint {
                x: 10.0,
                y: 10.0,
                event_name: "wheel".to_owned(),
                button: -1,
                buttons: Some(0),
                click_count: 0,
                delta_x: 0.0,
                delta_y: 1.0,
                pointer: RendererPointerEventProperties::default(),
                modifiers: 0,
                intercept_drags: false,
            },
        ))
        .expect("wheel input should enqueue")
        .wait()
    };
    // Refill a bounded set of input commands until the page itself signals
    // all three callbacks. They are registered by the first wheel handler,
    // so setup cannot satisfy this test before input starts. No evaluate or
    // capture barrier helps them run, and no fixed input count assumes how
    // many commands a machine needs to reach the first frame deadline.
    let mut pending = FuturesUnordered::new();
    for _ in 0..IN_FLIGHT {
        pending.push(enqueue_wheel());
    }
    let mut sent = IN_FLIGHT;
    let mut release_payload = Some(release_payload);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            tokio::select! {
                signal = &mut completed => {
                    signal.expect("page completion signal must remain open");
                    break;
                }
                request = &mut payload_requested, if release_payload.is_some() => {
                    request.expect("network request signal must remain open");
                    release_payload.take().unwrap().send(()).unwrap();
                }
                Some(result) = pending.next() => {
                    let (completion, _) = result.unwrap().into_completion_and_predecessor();
                    let (reply, _, _) = completion.into_parts();
                    assert!(matches!(reply, RendererPageReply::DevTools(RendererDevToolsPageReply::InputDispatchOutcome(outcome)) if outcome.handled));
                    pending.push(enqueue_wheel());
                    sent += 1;
                }
            }
        }
    })
    .await
    .expect("timer, network and frame callbacks must run during sustained input");
    assert!(
        release_payload.is_none(),
        "network response must be consumed"
    );
    release_completion.send(()).unwrap();
    payload_server.await.unwrap();
    completion_server.await.unwrap();
    while let Some(result) = pending.next().await {
        let (completion, _) = result.unwrap().into_completion_and_predecessor();
        let (reply, _, _) = completion.into_parts();
        assert!(
            matches!(reply, RendererPageReply::DevTools(RendererDevToolsPageReply::InputDispatchOutcome(outcome)) if outcome.handled)
        );
    }
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "JSON.stringify({...fairness,scrollTop:scroller.scrollTop})".to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    let state = mouse_input_json_witness(&reply);
    page.close_async().await.unwrap();
    assert_eq!(state["inputs"], serde_json::json!(sent), "{state}");
    assert_eq!(state["microtasks"], serde_json::json!(sent), "{state}");
    assert_eq!(state["deltaSum"], serde_json::json!(sent), "{state}");
    assert_eq!(state["scrollTop"], serde_json::json!(sent), "{state}");
    assert_eq!(state["errors"], serde_json::json!([]), "{state}");
    assert_eq!(state["networkBody"], "network-ready", "{state}");
    assert_eq!(state["samples"].as_object().unwrap().len(), 3, "{state}");
    for name in ["timer", "network", "frame"] {
        let sample = &state["samples"][name];
        let count = sample["inputs"].as_u64().unwrap();
        assert!(
            count > 0 && count < sent as u64,
            "{name} must execute before input drains: {state}"
        );
        assert_eq!(sample["microtasks"], sample["inputs"], "{name}: {state}");
        assert_eq!(sample["width"], sample["expectedWidth"], "{name}: {state}");
    }
}

/// How a client reaches the page: through a DevTools session, or directly as
/// the command line does.
#[derive(Clone, Copy, Debug)]
enum MouseCommandRoute {
    DevToolsSession,
    /// The first command to arrive is an ordinary one of another session.
    DevToolsSessionAfterAnother,
    Direct,
    /// A service worker has work for the owner all the time.
    DirectDuringServiceWorkerWakes,
}

/// Sends all presses and releases before the page handles the first one, while
/// `first_expression` waits to run. The events of `target` and the word `task`
/// for each call of `finish()` come back in their order.
async fn events_of_arrived_mouse_buttons(
    route: MouseCommandRoute,
    body: &str,
    first_expression: &str,
    gestures: &[(&str, i32, i32)],
) -> serde_json::Value {
    let runtime = JsRuntime::initialize();
    runtime
        .renderer_owner_handle()
        .configure_layout_policy(moli_page_types::LayoutPolicy::Realtime)
        .unwrap();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let html = format!(
        r#"<!doctype html>
        <style>
          #target, #cover {{ position: absolute; left: 0; top: 0; width: 200px; height: 30px }}
          #cover {{ display: none }}
          #field {{ position: absolute; left: 0; top: 100px }}
        </style>
        <script>
        window.events = [];
        window.finished = new Promise(resolve => {{
          window.finish = () => {{ events.push('task'); resolve(); }};
        }});
        // Long enough for a timer without a delay and for a frame to be due.
        window.keepBusy = (milliseconds = 40) => {{
          const end = performance.now() + milliseconds;
          while (performance.now() < end);
        }};
        </script>
        <input id=field><button id=target>Press</button><div id=cover></div>
        <script>
        for (const type of ['mousedown', 'mouseup', 'click', 'dblclick'])
          target.addEventListener(type, () => events.push(type));
        {body}
        </script>"#
    );
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url::Url::parse("https://example.test/arrived-mouse-buttons").unwrap(),
        &html,
    )
    .await;

    let (entered, release) = runtime.install_owner_command_dispatch_gate_for_testing();
    let gate = page
        .enqueue_protocol_command(RendererPageCommand::EvaluateExpression {
            expression: first_expression.to_owned(),
            await_promise: false,
        })
        .unwrap();
    let mut pending = vec![gate];
    if matches!(route, MouseCommandRoute::DevToolsSessionAfterAnother) {
        let ordinary_command = RendererPageCommand::EvaluateExpression {
            expression: "0".to_owned(),
            await_promise: false,
        };
        pending.push(
            page.enqueue_protocol_command_in_inspector_session(
                ordinary_command,
                Some("session-b".to_owned()),
            )
            .unwrap(),
        );
    }
    for &(event_name, buttons, click_count) in gestures {
        let command =
            RendererPageCommand::DevTools(RendererDevToolsPageCommand::DispatchMouseEventAtPoint {
                x: 15.0,
                y: 15.0,
                event_name: event_name.to_owned(),
                button: 0,
                buttons: Some(buttons),
                click_count,
                delta_x: 0.0,
                delta_y: 0.0,
                pointer: RendererPointerEventProperties::default(),
                modifiers: 0,
                intercept_drags: false,
            });
        pending.push(match route {
            MouseCommandRoute::DevToolsSession | MouseCommandRoute::DevToolsSessionAfterAnother => {
                page.enqueue_protocol_command_in_inspector_session(
                    command,
                    Some("session-a".to_owned()),
                )
                .unwrap()
            }
            MouseCommandRoute::Direct | MouseCommandRoute::DirectDuringServiceWorkerWakes => {
                page.enqueue_protocol_command(command).unwrap()
            }
        });
    }
    tokio::task::spawn_blocking(move || entered.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap()
        .expect("the first command must reach the owner");
    let service_worker_wakes = matches!(route, MouseCommandRoute::DirectDuringServiceWorkerWakes)
        .then(|| {
            runtime
                .browser_context_runtime()
                .service_worker_runtime()
                .keep_service_lane_ready_for_test()
        });
    release.send(()).unwrap();
    for command in pending {
        tokio::time::timeout(Duration::from_secs(5), command.wait())
            .await
            .expect("each press and release must complete")
            .unwrap();
    }
    drop(service_worker_wakes);

    // The last timer comes after those of all presses.
    let read_events = page.run_async_command(RendererPageCommand::EvaluateExpression {
        expression: r#"finished
  .then(() => new Promise(resolve => setTimeout(resolve)))
  .then(() => events.join(' '))"#
            .to_owned(),
        await_promise: true,
    });
    let (reply, _) = tokio::time::timeout(Duration::from_secs(5), read_events)
        .await
        .expect("the tasks of the press must run after the release")
        .unwrap();
    let events = renderer_json_value(reply).unwrap();
    page.close_async().await.unwrap();
    events
}

#[tokio::test(flavor = "multi_thread")]
async fn tasks_of_a_press_do_not_take_the_target_from_an_arrived_release() {
    const CLICK_BEFORE_TASK: &str = "mousedown mouseup click task";

    let changes_after_a_press = [
        (
            "a timer hides the target",
            "target.addEventListener('mousedown', () => {
               setTimeout(() => { target.style.display = 'none'; finish(); });
               keepBusy();
             });",
            CLICK_BEFORE_TASK,
        ),
        (
            "a timer moves the target",
            "target.addEventListener('mousedown', () => {
               setTimeout(() => { target.style.left = '300px'; finish(); });
               keepBusy();
             });",
            CLICK_BEFORE_TASK,
        ),
        (
            "a timer covers the target",
            "target.addEventListener('mousedown', () => {
               setTimeout(() => { cover.style.display = 'block'; finish(); });
               keepBusy();
             });",
            CLICK_BEFORE_TASK,
        ),
        (
            "a list of suggestions closes when its field loses the focus",
            "field.focus();
             field.addEventListener('blur', () => {
               setTimeout(() => { target.style.display = 'none'; finish(); });
               keepBusy();
             });",
            CLICK_BEFORE_TASK,
        ),
        (
            "a frame hides the target",
            "target.addEventListener('mousedown', () => {
               requestAnimationFrame(() => { target.style.display = 'none'; finish(); });
               keepBusy();
             });",
            CLICK_BEFORE_TASK,
        ),
        (
            "a later timer hides the target",
            "target.addEventListener('mousedown', () => {
               setTimeout(() => { target.style.display = 'none'; finish(); }, 150);
             });",
            CLICK_BEFORE_TASK,
        ),
        (
            "a list of suggestions closes during the press",
            "field.focus();
             field.addEventListener('blur', () => {
               target.style.display = 'none';
               finish();
             });",
            // The press itself removed the target, so browsers send no click.
            "mousedown task",
        ),
    ];

    for (change, body, expected) in changes_after_a_press {
        let events = events_of_arrived_mouse_buttons(
            MouseCommandRoute::DevToolsSession,
            body,
            "0",
            &[("mousedown", 1, 1), ("mouseup", 0, 1)],
        )
        .await;

        assert_eq!(events, expected, "{change}");
    }
}

/// Playwright sends a double click without waiting between its events. Chromium
/// then runs all four before the tasks that the first press queued.
#[tokio::test(flavor = "multi_thread")]
async fn arrived_events_of_a_double_click_run_before_page_tasks() {
    for route in [
        MouseCommandRoute::DevToolsSession,
        MouseCommandRoute::Direct,
    ] {
        let events = events_of_arrived_mouse_buttons(
            route,
            "target.addEventListener('mousedown', () => { setTimeout(finish); keepBusy(); });",
            "0",
            &[
                ("mousedown", 1, 1),
                ("mouseup", 0, 1),
                ("mousedown", 1, 2),
                ("mouseup", 0, 2),
            ],
        )
        .await;

        assert_eq!(
            events, "mousedown mouseup click mousedown mouseup click dblclick task task",
            "{route:?}"
        );
    }
}

/// One wake stands for the commands of all sessions. It is announced for the
/// ordinary command, before the press arrives.
#[tokio::test(flavor = "multi_thread")]
async fn a_press_behind_a_command_of_another_session_runs_before_page_tasks() {
    let events = events_of_arrived_mouse_buttons(
        MouseCommandRoute::DevToolsSessionAfterAnother,
        "",
        "setTimeout(() => { target.style.display = 'none'; finish(); }); keepBusy();",
        &[("mousedown", 1, 1), ("mouseup", 0, 1)],
    )
    .await;

    assert_eq!(events, "mousedown mouseup click task");
}

/// The page is busy until its first memory maintenance is due, so that a page
/// task and the maintenance both wait when the press arrives.
#[tokio::test(flavor = "multi_thread")]
async fn no_page_task_runs_between_a_press_and_a_release_when_maintenance_is_due() {
    let busy_milliseconds =
        crate::script_vm::ISOLATE_MEMORY_PRESSURE_SAMPLE_INTERVAL.as_millis() + 100;
    let first_expression = format!(
        "setTimeout(() => {{ target.style.display = 'none'; finish(); }});
         keepBusy({busy_milliseconds});"
    );
    let events = events_of_arrived_mouse_buttons(
        MouseCommandRoute::Direct,
        "",
        &first_expression,
        &[("mousedown", 1, 1), ("mouseup", 0, 1)],
    )
    .await;

    assert_eq!(events, "mousedown mouseup click task");
}

#[tokio::test(flavor = "multi_thread")]
async fn no_page_task_runs_between_a_press_and_a_release_when_a_worker_wakes_the_owner() {
    let events = events_of_arrived_mouse_buttons(
        MouseCommandRoute::DirectDuringServiceWorkerWakes,
        "",
        "setTimeout(() => { target.style.display = 'none'; finish(); }); keepBusy();",
        &[("mousedown", 1, 1), ("mouseup", 0, 1)],
    )
    .await;

    assert_eq!(events, "mousedown mouseup click task");
}

#[tokio::test(flavor = "multi_thread")]
async fn arrived_clicks_do_not_hold_back_page_tasks_forever() {
    let clicks = [("mousedown", 1, 1), ("mouseup", 0, 1)].repeat(50);

    for route in [
        MouseCommandRoute::DevToolsSession,
        MouseCommandRoute::Direct,
    ] {
        let events = events_of_arrived_mouse_buttons(
            route,
            "target.addEventListener('mousedown', () => {
               setTimeout(finish);
               keepBusy();
             }, { once: true });",
            "0",
            &clicks,
        )
        .await;
        let (before_task, _) = events.as_str().unwrap().split_once("task").unwrap();
        let input_count = before_task
            .split_whitespace()
            .filter(|event| matches!(*event, "mousedown" | "mouseup"))
            .count();

        // Another turn of the page, such as a frame, can come before the timer,
        // and eight inputs may go before each turn.
        assert!((2..25).contains(&input_count), "{route:?}: {events}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn realtime_input_scroll_io_and_dynamic_checkbox_complete_without_capture() {
    let runtime = JsRuntime::initialize();
    runtime
        .renderer_owner_handle()
        .configure_layout_policy(moli_page_types::LayoutPolicy::Realtime)
        .unwrap();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let (base_url, ready, release_response, server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/realtime-input-ready",
            "ok",
            "text/plain; charset=utf-8",
        )
        .await;
    let mut page = create_test_html_page(&runtime, &loader,
        url::Url::parse(&format!("{base_url}/page")).unwrap(), r#"
        <!doctype html><div id=scroller style="position:absolute;left:0;top:0;width:200px;height:100px;overflow:auto">
          <div style="height:300px"></div><div id=sentinel style="height:20px"></div>
        </div><script>
        window.events=[];window.clicks=0;
        scroller.addEventListener('wheel',event=>{
          events.push('wheel:'+event.deltaY);Promise.resolve().then(()=>events.push('wheel-microtask'));
        });
        window.io=new IntersectionObserver(entries=>{
          if(!entries.some(entry=>entry.isIntersecting))return;
          io.disconnect();events.push('io');
          const input=document.createElement('input');input.id='toggle';input.type='checkbox';
          input.style.cssText='position:fixed;left:230px;top:20px;width:24px;height:24px;margin:0;opacity:0';
          input.addEventListener('click',()=>{
            clicks++;events.push('click');Promise.resolve().then(()=>events.push('click-microtask'));
          });
          document.body.append(input);fetch('/realtime-input-ready');
        },{root:scroller});io.observe(sentinel);
        </script>
    "#).await;
    let outcome = dispatch_wheel_for_action_window_test(&page, 300.0).await;
    assert!(outcome.handled);
    tokio::time::timeout(Duration::from_secs(5), ready)
        .await
        .expect("wheel and IO must advance without a screenshot or barrier command")
        .unwrap();
    release_response.send(()).unwrap();
    server.await.unwrap();
    for (event, buttons) in [("mousedown", 1), ("mouseup", 0)] {
        page.run_async_command(RendererPageCommand::DevTools(
            RendererDevToolsPageCommand::DispatchMouseEventAtPoint {
                x: 240.0,
                y: 30.0,
                event_name: event.to_owned(),
                button: 0,
                buttons: Some(buttons),
                click_count: 1,
                delta_x: 0.0,
                delta_y: 0.0,
                pointer: RendererPointerEventProperties::default(),
                modifiers: 0,
                intercept_drags: false,
            },
        ))
        .await
        .unwrap();
    }
    let (reply, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "JSON.stringify([scroller.scrollTop,toggle.checked,clicks,events])"
                .to_owned(),
            await_promise: false,
        })
        .await
        .unwrap();
    let value = renderer_json_value(reply);
    page.close_async().await.unwrap();
    assert_eq!(
        value,
        Some(serde_json::json!(
            "[220,true,1,[\"wheel:300\",\"wheel-microtask\",\"io\",\"click\",\"click-microtask\"]]"
        ))
    );
}

#[tokio::test(flavor = "current_thread")]
async fn mouse_input_completion_publishes_handler_navigation_once() {
    let runtime = initialize_layout_test_runtime();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    for (listener, event_name, microtask, navigates, cancel) in [
        ("mousedown", "mousedown", false, true, false),
        ("pointerdown", "mousedown", false, true, false),
        ("mousemove", "mousemove", false, true, false),
        ("pointermove", "mousemove", false, true, false),
        ("mousedown", "mousedown", true, true, false),
        ("pointermove", "mousemove", true, true, false),
        ("mousedown", "mousedown", false, true, true),
        ("pointerdown", "mousedown", true, true, true),
        ("mousedown", "mousedown", false, false, false),
        ("mousemove", "mousemove", true, false, true),
    ] {
        let body = if navigates {
            "location.href = 'https://example.test/next.html';"
        } else {
            "window.handlerRan = true;"
        };
        let handler = if microtask {
            format!("queueMicrotask(() => {{ {body} }});")
        } else {
            body.to_owned()
        };
        let html = format!(
            "<!doctype html><button id='target' style='width:200px;height:80px'>go</button><script>window.handlerRuns=0;target.addEventListener('{listener}', (event) => {{ window.handlerRuns++; if ({cancel}) event.preventDefault(); {handler} }}, {{once:true}});window.handlerInstalled=true;</script>"
        );
        let mut page = create_test_html_page_with_navigation_dispatch(
            &runtime,
            &loader,
            url::Url::parse("https://example.test/source.html").unwrap(),
            &html,
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
        )
        .await;
        capture_screenshot_for_renderer_page(&page).await;
        let (snapshot, _) = page
            .run_async_command(RendererPageCommand::PageDiagnosticsSnapshot)
            .await
            .expect("source snapshot");
        let RendererPageReply::PageDiagnosticsSnapshot(snapshot) = snapshot else {
            panic!("expected diagnostics snapshot");
        };
        let source_document = snapshot
            .document_lifecycle_identity()
            .expect("source identity");
        let (preflight, _) = page.run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "JSON.stringify([document.elementFromPoint(30,30).id,window.handlerInstalled,window.handlerRuns])".to_owned(),
            await_promise: false,
        }).await.expect("input fixture preflight");
        assert_eq!(
            mouse_input_json_witness(&preflight),
            serde_json::json!(["target", true, 0])
        );
        output_rx.drain();
        let (reply, _) = page
            .run_async_command(RendererPageCommand::DevTools(
                RendererDevToolsPageCommand::DispatchMouseEventAtPoint {
                    x: 30.0,
                    y: 30.0,
                    event_name: event_name.to_owned(),
                    button: if event_name == "mousedown" { 0 } else { -1 },
                    buttons: Some(if event_name == "mousedown" { 1 } else { 0 }),
                    click_count: 1,
                    delta_x: 0.0,
                    delta_y: 0.0,
                    pointer: RendererPointerEventProperties::default(),
                    modifiers: 0,
                    intercept_drags: false,
                },
            ))
            .await
            .expect("input command");
        let RendererPageReply::DevTools(RendererDevToolsPageReply::InputDispatchOutcome(outcome)) =
            reply
        else {
            panic!("expected input outcome");
        };
        assert_eq!(
            outcome.triggered_top_level_navigation, navigates,
            "{listener}, microtask={microtask}"
        );
        let navigations = output_rx
            .drain()
            .into_iter()
            .flat_map(RendererOutputPublication::into_records)
            .filter_map(|record| match record.into_parts().1 {
                RendererOutputItem::OwnerAction(
                    RendererOwnerAction::TopLevelLocationNavigation(navigation),
                ) => Some(navigation),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            navigations.len(),
            usize::from(navigates),
            "{listener}, microtask={microtask}"
        );
        if let Some(navigation) = navigations.first() {
            assert_eq!(navigation.source_document(), source_document);
            assert_eq!(navigation.url(), "https://example.test/next.html");
        }
        assert_eq!(
            has_pending_location_navigation_for_test(&page).await,
            Some(false),
            "completed input must not leave navigation for a later Runtime command"
        );
        // Read only after the command's navigation-output assertions: a
        // Runtime command must not make a broken input publication look green.
        let (handler_runs, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpression {
                expression: "window.handlerRuns".to_owned(),
                await_promise: false,
            })
            .await
            .expect("handler execution witness");
        assert_eq!(
            renderer_json_value(handler_runs),
            Some(serde_json::json!(1))
        );
        assert!(
            output_rx
                .drain()
                .into_iter()
                .flat_map(RendererOutputPublication::into_records)
                .all(|record| !matches!(
                    record.item(),
                    RendererOutputItem::OwnerAction(
                        RendererOwnerAction::TopLevelLocationNavigation(_)
                    )
                )),
            "the next command must not republish the input navigation"
        );
        page.close_async().await.expect("close input fixture");
    }
}
#[tokio::test(flavor = "current_thread")]
async fn mouse_input_completion_preserves_standalone_and_child_navigation_scope() {
    let runtime = initialize_layout_test_runtime();
    let (output_tx, mut output_rx) = renderer_external_activity_test_channel();
    runtime.set_renderer_output_transport_sender(output_tx);
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    for (case, mode) in [
        (
            "standalone",
            RendererTopLevelNavigationDispatch::FollowInStandaloneAdapter,
        ),
        (
            "child self",
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
        ),
        (
            "child top",
            RendererTopLevelNavigationDispatch::DelegateToBrowser,
        ),
    ] {
        let html = if case == "standalone" {
            "<!doctype html><button id='target' style='width:200px;height:80px' onmousedown=\"location.href='data:text/html,next'\">go</button>".to_owned()
        } else {
            let navigation = if case == "child top" {
                "top.location.href='https://example.test/next.html'"
            } else {
                "location.href='data:text/html,child-next'"
            };
            let child = format!(
                "<!doctype html><button id='target' style='width:200px;height:80px' onmousedown=\"parent.handlerRuns++;{navigation}\">go</button>"
            );
            let child_literal = serde_json::to_string(&child).expect("child HTML literal");
            format!(
                "<!doctype html><script>window.handlerRuns=0;</script><iframe id='frame' style='position:absolute;left:0;top:0;border:0;width:400px;height:200px'></iframe><script>frame.srcdoc={child_literal};</script>"
            )
        };
        let mut page = create_test_html_page_with_navigation_dispatch(
            &runtime,
            &loader,
            url::Url::parse("https://example.test/source.html").unwrap(),
            &html,
            mode,
        )
        .await;
        capture_screenshot_for_renderer_page(&page).await;
        let hit_expression = if case == "standalone" {
            "document.elementFromPoint(30,30).id"
        } else {
            "document.getElementById('frame').contentDocument.elementFromPoint(30,30).id"
        };
        let (hit, _) = page
            .run_async_command(RendererPageCommand::EvaluateExpression {
                expression: hit_expression.to_owned(),
                await_promise: false,
            })
            .await
            .expect("scope fixture hit preflight");
        assert_eq!(
            renderer_json_value(hit),
            Some(serde_json::json!("target")),
            "{case}"
        );
        page.run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "document.elementFromPoint(0, 0); true".to_owned(),
            await_promise: false,
        })
        .await
        .expect("publish root geometry before mouse input");

        output_rx.drain();
        let (reply, _) = page
            .run_async_command(RendererPageCommand::DevTools(
                RendererDevToolsPageCommand::DispatchMouseEventAtPoint {
                    x: 30.0,
                    y: 30.0,
                    event_name: "mousedown".to_owned(),
                    button: 0,
                    buttons: Some(1),
                    click_count: 1,
                    delta_x: 0.0,
                    delta_y: 0.0,
                    pointer: RendererPointerEventProperties::default(),
                    modifiers: 0,
                    intercept_drags: false,
                },
            ))
            .await
            .expect("scope input command");
        let RendererPageReply::DevTools(RendererDevToolsPageReply::InputDispatchOutcome(outcome)) =
            reply
        else {
            panic!("expected input outcome");
        };
        assert_eq!(
            outcome.triggered_top_level_navigation,
            case != "child self",
            "{case}"
        );
        let navigations = output_rx
            .drain()
            .into_iter()
            .flat_map(RendererOutputPublication::into_records)
            .filter_map(|record| match record.into_parts().1 {
                RendererOutputItem::OwnerAction(
                    RendererOwnerAction::TopLevelLocationNavigation(navigation),
                ) => Some(navigation),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            navigations.len(),
            usize::from(case == "child top"),
            "{case}"
        );
        if let Some(navigation) = navigations.first() {
            assert_eq!(navigation.url(), "https://example.test/next.html");
        }
        if case != "standalone" {
            let (witness, _) = page
                .run_async_command(RendererPageCommand::EvaluateExpression {
                    expression:
                        "JSON.stringify([window.handlerRuns,!!document.getElementById('frame')])"
                            .to_owned(),
                    await_promise: false,
                })
                .await
                .expect("child input witness after publication assertions");
            assert_eq!(
                mouse_input_json_witness(&witness),
                serde_json::json!([1, true]),
                "{case}"
            );
        }
        page.close_async().await.expect("close scope fixture");
    }
}
#[tokio::test(flavor = "multi_thread")]
async fn owner_scheduler_applies_a_wheel_batch_at_the_fixed_action_window_deadline() {
    let runtime = initialize_layout_test_runtime();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
        .expect("default resource request client");
    let (base_url, effect_request_seen, release_effect_response, effect_server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/action-window-scroll-applied",
            "ok",
            "text/plain; charset=utf-8",
        )
        .await;
    let page_url = url::Url::parse(&format!("{base_url}/page")).expect("page URL");
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        page_url,
        r#"<!doctype html>
<style>
html, body { margin: 0; }
body { height: 1200px; }
#target { position: absolute; top: 250px; width: 20px; height: 20px; }
</style>
<div id="target"></div>
<script>
globalThis.__lmActionWindowWheelLog = [];
globalThis.__lmActionWindowIoLog = [];
addEventListener("wheel", event => {
  __lmActionWindowWheelLog.push("event:" + event.deltaY);
  if (event.deltaY === 25) event.preventDefault();
  Promise.resolve().then(() => {
    __lmActionWindowWheelLog.push("microtask:" + event.deltaY);
  });
}, { capture: true, passive: false });
</script>"#,
    )
    .await;
    page.run_async_command(RendererPageCommand::SetViewportSurface(Some(
        crate::protocol_types::ViewportSurface {
            inner_width: 200,
            inner_height: 200,
            outer_width: 200,
            outer_height: 200,
            device_pixel_ratio: 1.0,
            screen_width: 200,
            screen_height: 200,
            screen_avail_width: 200,
            screen_avail_height: 200,

            ..Default::default()
        },
    )))
    .await
    .expect("action-window viewport should update");
    capture_screenshot_for_renderer_page(&page).await;
    let (observer_installed, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"
globalThis.__lmActionWindowObserver = new IntersectionObserver(entries => {
  const entry = entries.find(candidate => candidate.target.id === "target");
  if (!entry) return;
  __lmActionWindowIoLog.push(entry.isIntersecting);
});
__lmActionWindowObserver.observe(document.getElementById("target"));
addEventListener("scroll", () => fetch("/action-window-scroll-applied"), { once: true });
"installed"
"#
            .to_owned(),
            await_promise: false,
        })
        .await
        .expect("IntersectionObserver should install");
    assert_eq!(
        renderer_json_value(observer_installed),
        Some(serde_json::json!("installed"))
    );
    let (initial_intersection, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "JSON.stringify(__lmActionWindowIoLog)".to_owned(),
            await_promise: false,
        })
        .await
        .expect("initial intersection state should be observable");
    assert_eq!(
        renderer_json_value(initial_intersection),
        Some(serde_json::json!("[false]"))
    );

    let opened_at = std::time::Instant::now();
    for delta_y in [100.0, -100.0, 10.0, 15.0, -5.0, 100.0] {
        let outcome = dispatch_wheel_for_action_window_test(&page, delta_y).await;
        assert!(outcome.handled, "wheel admission should be acknowledged");
    }

    tokio::time::timeout(Duration::from_secs(3), effect_request_seen)
        .await
        .expect("the owner scheduler should apply the wheel batch at its deadline")
        .expect("scroll effect signal should remain open");
    assert!(
        opened_at.elapsed() >= Duration::from_millis(900),
        "the fixed one-second action window must not apply immediately"
    );
    release_effect_response
        .send(())
        .expect("scroll effect response should release once");
    effect_server
        .await
        .expect("scroll effect server should finish");

    let (state, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"JSON.stringify({
  scrollY,
  wheelLog: __lmActionWindowWheelLog,
  ioLog: __lmActionWindowIoLog
})"#
            .to_owned(),
            await_promise: false,
        })
        .await
        .expect("applied action-window state should remain observable");
    assert_eq!(
        renderer_json_value(state),
        Some(serde_json::json!(
            r#"{"scrollY":100,"wheelLog":["event:100","event:-100","event:25","event:-5","event:100","microtask:100","microtask:-100","microtask:25","microtask:-5","microtask:100"],"ioLog":[false]}"#
        ))
    );

    page.close_async()
        .await
        .expect("action-window deadline page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn wheel_batch_stops_on_document_replacement() {
    let runtime = initialize_layout_test_runtime();
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
        .expect("default resource request client");
    let url = url::Url::parse("https://example.test/action-window-document-open").unwrap();
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        url,
        r#"<!doctype html>
<style>html, body { margin: 0; } body { height: 1200px; }</style>
<script>
globalThis.__lmRetiredDeltas = [];
globalThis.__lmReplacementDeltas = [];
document.addEventListener("wheel", event => {
  __lmRetiredDeltas.push(event.deltaY);
  document.open();
  document.write("<!doctype html><body style='height:1200px'>replacement</body>");
  document.close();
  document.addEventListener("wheel", replacementEvent => {
    __lmReplacementDeltas.push(replacementEvent.deltaY);
  }, { capture: true });
}, { capture: true, once: true });
</script>"#,
    )
    .await;

    capture_screenshot_for_renderer_page(&page).await;

    for delta_y in [10.0, 20.0, -30.0] {
        assert!(
            dispatch_wheel_for_action_window_test(&page, delta_y)
                .await
                .handled
        );
    }

    let (state, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"JSON.stringify({
  retired: __lmRetiredDeltas,
  replacement: __lmReplacementDeltas
})"#
            .to_owned(),
            await_promise: false,
        })
        .await
        .expect("the explicit read barrier should apply the pending wheel batch");
    assert_eq!(
        renderer_json_value(state),
        Some(serde_json::json!(r#"{"retired":[30],"replacement":[]}"#)),
        "actions admitted for the retired lifecycle must not continue in its document.open replacement"
    );

    page.close_async()
        .await
        .expect("document replacement action-window page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn page_producer_wake_is_admitted_during_sustained_command_input() {
    const COMMAND_COUNT: usize = 32;

    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let (base_url, delivery_request_seen, release_delivery_response, server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/page-admission-command-fairness",
            "ok",
            "text/plain; charset=utf-8",
        )
        .await;
    let page_url = url::Url::parse(&format!("{base_url}/page")).expect("page URL");
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        page_url,
        "<!doctype html><body>Page admission command fairness</body>",
    )
    .await;

    // Queue the producer setup first, then populate the command channel
    // without yielding. The BroadcastChannel wake must pass the owner
    // admission boundary before that already-ready command batch drains.
    let setup = page
        .enqueue_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"(() => {
  globalThis.__lmPageAdmissionCommandCount = 0;
  globalThis.__lmPageAdmissionCountAtDelivery = null;
  const receiver = new BroadcastChannel('page-admission-command-fairness');
  const sender = new BroadcastChannel('page-admission-command-fairness');
  globalThis.__lmPageAdmissionChannels = { receiver, sender };
  receiver.onmessage = () => {
    globalThis.__lmPageAdmissionCountAtDelivery =
      globalThis.__lmPageAdmissionCommandCount;
    fetch('/page-admission-command-fairness');
  };
  sender.postMessage('go');
  return 'scheduled';
})()"#
                .to_owned(),
            await_promise: false,
        })
        .expect("BroadcastChannel setup command should enqueue");
    let mut command_batch = Vec::with_capacity(COMMAND_COUNT);
    for _ in 0..COMMAND_COUNT {
        command_batch.push(
            page.enqueue_async_command(RendererPageCommand::EvaluateExpression {
                expression: "++globalThis.__lmPageAdmissionCommandCount".to_owned(),
                await_promise: false,
            })
            .expect("command-fairness probe should enqueue"),
        );
    }
    let setup_completion = setup
        .wait()
        .await
        .expect("BroadcastChannel setup command should run");
    let (setup_completion, _renderer_output_predecessor) =
        setup_completion.into_completion_and_predecessor();
    let (setup_reply, _, _) = setup_completion.into_parts();
    assert_eq!(
        renderer_json_value(setup_reply),
        Some(serde_json::json!("scheduled"))
    );

    tokio::time::timeout(Duration::from_secs(2), delivery_request_seen)
        .await
        .expect("Page admissions must not remain hidden behind the command queue")
        .expect("delivery effect request signal should remain open");
    release_delivery_response
        .send(())
        .expect("delivery effect response should release once");
    server
        .await
        .expect("Page admission fairness server should finish");
    for command in command_batch {
        command
            .wait()
            .await
            .expect("queued command-fairness probe should complete");
    }

    let (observed, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "globalThis.__lmPageAdmissionCountAtDelivery".to_owned(),
            await_promise: false,
        })
        .await
        .expect("Page admission fairness result should remain observable");
    let count_at_delivery = renderer_json_value(observed)
        .and_then(|value| value.as_u64())
        .expect("delivery handler should capture the command count");
    assert!(
        count_at_delivery < COMMAND_COUNT as u64,
        "a ready Page producer wake must not wait for the entire command queue: {count_at_delivery}"
    );
    assert!(
        count_at_delivery <= 1,
        "one admitted producer Page turn may allow at most one ready command to overtake: {count_at_delivery}"
    );

    page.close_async()
        .await
        .expect("Page admission fairness page should close");
}
#[tokio::test(flavor = "multi_thread")]
async fn due_page_deadline_is_admitted_during_sustained_command_input() {
    const COMMAND_COUNT: usize = 1_024;

    let runtime = JsRuntime::initialize();
    let loader =
        ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("default loader");
    let (base_url, timer_request_seen, release_timer_response, server) =
        spawn_owner_wake_gated_server_with_content_type(
            "/page-deadline-command-fairness",
            "ok",
            "text/plain; charset=utf-8",
        )
        .await;
    let page_url = url::Url::parse(&format!("{base_url}/page")).expect("page URL");
    let mut page = create_test_html_page(
        &runtime,
        &loader,
        page_url,
        "<!doctype html><body>Page deadline command fairness</body>",
    )
    .await;

    let setup = page
        .enqueue_async_command(RendererPageCommand::EvaluateExpression {
            expression: r#"(() => {
  globalThis.__lmPageDeadlineCommandCount = 0;
  globalThis.__lmPageDeadlineCountAtCallback = null;
  setTimeout(() => {
    globalThis.__lmPageDeadlineCountAtCallback =
      globalThis.__lmPageDeadlineCommandCount;
    fetch('/page-deadline-command-fairness');
  }, 0);
  return 'scheduled';
})()"#
                .to_owned(),
            await_promise: false,
        })
        .expect("zero-delay timer setup command should enqueue");
    let mut command_batch = Vec::with_capacity(COMMAND_COUNT);
    for _ in 0..COMMAND_COUNT {
        command_batch.push(
            page.enqueue_async_command(RendererPageCommand::EvaluateExpression {
                expression: "++globalThis.__lmPageDeadlineCommandCount".to_owned(),
                await_promise: false,
            })
            .expect("deadline command-fairness probe should enqueue"),
        );
    }
    setup
        .wait()
        .await
        .expect("zero-delay timer setup command should run");

    tokio::time::timeout(Duration::from_secs(2), timer_request_seen)
        .await
        .expect("a due Page deadline must not remain hidden behind the command queue")
        .expect("timer effect request signal should remain open");
    release_timer_response
        .send(())
        .expect("timer effect response should release once");
    server
        .await
        .expect("Page deadline fairness server should finish");
    for command in command_batch {
        command
            .wait()
            .await
            .expect("queued deadline command-fairness probe should complete");
    }

    let (observed, _) = page
        .run_async_command(RendererPageCommand::EvaluateExpression {
            expression: "globalThis.__lmPageDeadlineCountAtCallback".to_owned(),
            await_promise: false,
        })
        .await
        .expect("Page deadline fairness result should remain observable");
    let count_at_callback = renderer_json_value(observed)
        .and_then(|value| value.as_u64())
        .expect("timer callback should capture the command count");
    assert!(
        count_at_callback < COMMAND_COUNT as u64,
        "a Page deadline that becomes due must interrupt sustained command admission: {count_at_callback}"
    );

    page.close_async()
        .await
        .expect("Page deadline fairness page should close");
}
