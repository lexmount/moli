use super::{
    ChildFrameSemanticTurnKind, new_storage_page_task_executor_test_vm, new_storage_test_vm,
};
use crate::network::ResourceRequestClient;

#[tokio::test(flavor = "current_thread")]
async fn hidden_content_remembers_inner_size_only_at_rendering_updates() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://remembered-size.test/");
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval(r#"
        document.body.innerHTML = '<div id="target" style="contain-intrinsic-size:auto 1px;padding:3px;border:2px solid"><div style="height:50px"></div></div>';
        requestAnimationFrame(() => {});
    "#).unwrap();
    assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
    // Forced layout between rendering updates must not replace the sample.
    assert_eq!(
        vm.eval("target.firstChild.style.height='80px'; String(target.offsetHeight)")
            .unwrap(),
        "90"
    );
    assert_eq!(
        vm.eval("target.style.contain='size'; String(target.offsetHeight)")
            .unwrap(),
        "11"
    );
    assert_eq!(
        vm.eval("target.style.contentVisibility='hidden'; String(target.offsetHeight)")
            .unwrap(),
        "60"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_range_clamp_queues_scroll_once_and_does_not_restore_the_old_position() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://scroll-clamp.test/");
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval(
        r#"
        document.body.style.cssText = "margin:0; height:4000px";
        scrollTo(0, 300);
        requestAnimationFrame(() => {});
    "#,
    )
    .unwrap();
    assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
    vm.eval(
        r#"
        globalThis.events = [];
        document.addEventListener("scroll", () => events.push("scroll:" + scrollY));
        document.addEventListener("scrollend", () => events.push("end:" + scrollY));
        requestAnimationFrame(() => {
            document.body.style.height = "20px";
            requestAnimationFrame(() => { document.body.style.height = "4000px"; });
        });
    "#,
    )
    .unwrap();
    assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
    assert_eq!(vm.eval("events.length + ',' + scrollY").unwrap(), "0,0");
    assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
    vm.eval("requestAnimationFrame(() => {})").unwrap();
    assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
    assert_eq!(
        vm.eval("[...events, scrollY].join(',')").unwrap(),
        "scroll:0,end:0,0"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn focus_fixup_bounds_runaway_blur_handlers_and_their_microtasks() {
    use crate::v8_execution_watchdog::{V8ExecutionWatchdog, V8ExecutionWatchdogKind};

    let _budget = V8ExecutionWatchdog::override_timeout_for_test(
        V8ExecutionWatchdogKind::FocusFixup,
        std::time::Duration::from_millis(50),
    );
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for runaway in [
        "while (true) {}",
        "queueMicrotask(() => { while (true) {} });",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm("https://focus-fixup-watchdog.test/");
        vm.eval(&format!(
            r#"
const root = document.documentElement || document.appendChild(document.createElement('html'));
const body = document.body || root.appendChild(document.createElement('body'));
const button = body.appendChild(document.createElement('button'));
globalThis.__blurCount = 0;
button.addEventListener('blur', () => {{
  __blurCount++;
  {runaway}
}});
button.focus();
button.hidden = true;
"#
        ))
        .expect("queue native focus fixup without an author timer or frame callback");
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .expect("runaway focus event work must return control to the Page executor");
        assert_eq!(
            vm.eval("[__blurCount, document.activeElement === document.body, 6 * 7].join('|')")
                .expect("the isolate must recover after focus fixup termination"),
            "1|true|42",
            "{runaway}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn focus_fixup_revalidates_the_document_after_animation_callbacks() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://focus-fixup-rendering.test/");
    let count = vm
        .eval(include_str!("../../../tests/fixtures/focus-fixup.js"))
        .expect("focus fixup scenarios")
        .parse::<usize>()
        .unwrap();
    for index in 0..count {
        let name = vm
            .eval(&format!("__focusFixup.setup({index})"))
            .expect("set up focus loss without invoking author timer getters");
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .expect("native rendering opportunities should settle focus fixup");
        let result = vm.eval("JSON.stringify(__focusFixup.snapshot())").unwrap();
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        for phase in ["sync", "microtask"] {
            assert_eq!(result[phase], result["expectedBefore"], "{name}: {result}");
        }
        assert_eq!(result["frame"], result["expectedFrame"], "{name}: {result}");
        assert_eq!(result["final"], result["expected"], "{name}: {result}");
        assert_eq!(result["timerGets"], 0, "{name}: {result}");
        let events = result["events"].as_array().unwrap();
        if result["expected"] == "focus" {
            assert!(events.is_empty(), "{name}: {result}");
        } else {
            assert_eq!(
                events.first().map(|e| &e["type"]),
                Some(&serde_json::json!("blur")),
                "{name}: {result}"
            );
            assert!(
                events.iter().all(|e| e["trusted"] == true),
                "{name}: {result}"
            );
            if result["expected"] == "BODY" {
                assert_eq!(events.len(), 2, "{name}: {result}");
                assert!(
                    events.iter().all(|e| e["nullRelatedTarget"] == true),
                    "{name}: {result}"
                );
            }
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn focus_fixup_keeps_document_replacement_and_child_retirement_boundaries() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://focus-fixup-owner.test/");
    vm.eval(
        r#"
const root = document.documentElement || document.appendChild(document.createElement('html'));
const body = document.body || root.appendChild(document.createElement('body'));
body.innerHTML = '<button id="old">old</button>';
globalThis.__focusFixupLifecycle = [];
const old = document.getElementById('old');
old.focus();
old.disabled = true;
requestAnimationFrame(() => {
  __focusFixupLifecycle.push('old-frame:' + document.activeElement.id);
  document.open();
  document.write('<!doctype html><button id="replacement">replacement</button>');
  document.close();
  const replacement = document.getElementById('replacement');
  replacement.focus();
  replacement.addEventListener('blur', () => __focusFixupLifecycle.push('replacement-blur'));
  replacement.disabled = true;
  requestAnimationFrame(() => {
    __focusFixupLifecycle.push('replacement-frame:' + document.activeElement.id);
    requestAnimationFrame(() => __focusFixupLifecycle.push(document.activeElement.tagName));
  });
});
"#,
    )
    .expect("queue fixup across document.open in an animation callback");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("replacement Document should receive its own rendering update");
    assert_eq!(
        vm.eval("__focusFixupLifecycle.join('|')").unwrap(),
        "old-frame:old|replacement-frame:replacement|replacement-blur|BODY"
    );

    vm.eval(
        r#"
document.body.innerHTML = '<iframe id="retired"></iframe><button id="parent-focus">parent</button>';
const retired = document.getElementById('retired');
const child = retired.contentWindow;
child.document.body.innerHTML = '<button id="child-focus">child</button>';
const childFocus = child.document.getElementById('child-focus');
childFocus.focus();
childFocus.disabled = true;
childFocus.addEventListener('blur', () => __focusFixupLifecycle.push('child-blur'));
child.requestAnimationFrame(() => __focusFixupLifecycle.push('retired-child-frame'));
retired.remove();
document.getElementById('parent-focus').focus();
__focusFixupLifecycle.length = 0;
"#,
    )
    .expect("retire a child with focus fixup and callbacks pending");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("retired child work should be discarded");
    assert_eq!(vm.eval("__focusFixupLifecycle.join('|')").unwrap(), "");
    assert_eq!(
        vm.eval("document.activeElement.id").unwrap(),
        "parent-focus"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn window_scroll_coalesces_into_one_rendering_update_without_a_timer() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://scroll-rendering-update.test/");

    vm.eval(
        r#"
globalThis.__scrollLog = [];
document.addEventListener("scroll", () => __scrollLog.push("scroll:" + scrollY));
document.addEventListener("scrollend", () => __scrollLog.push("scrollend:" + scrollY));
document.body.style.height = "200vh";
scrollTo(0, 10);
scrollTo(0, 20);
scrollTo(0, 20);
"queued"
"#,
    )
    .expect("scroll producers should run");

    assert!(
        !vm.has_ready_timeout(),
        "Document scroll events must not manufacture a PageTimer descriptor"
    );
    assert_eq!(
        vm.eval("__scrollLog.join('|')")
            .expect("pre-turn log should be readable"),
        "",
        "scroll events must remain deferred until the rendering turn"
    );
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .expect("rendering update should run"),
        "coalesced scrolls should retain one production source task"
    );
    assert_eq!(
        vm.eval("__scrollLog.join('|')")
            .expect("post-turn log should be readable"),
        "scroll:20|scrollend:20"
    );
    assert!(
        !vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .expect("empty rendering source should remain usable"),
        "three synchronous scrolls of one Document must coalesce to one update"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn scroll_precedes_animation_start_in_one_rendering_opportunity() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm("https://animation-scroll-rendering-fifo.test/");

    vm.eval(
        r#"
const root = document.documentElement || document.appendChild(document.createElement("html"));
const head = document.head || root.appendChild(document.createElement("head"));
const body = document.body || root.appendChild(document.createElement("body"));
head.appendChild(document.createElement("style")).textContent = `
  @keyframes pulse { from { left: 0px; } to { left: 10px; } }
  #animated { position: relative; animation: pulse 1s linear; }
`;
body.innerHTML = `<div id="animated"></div>`;
globalThis.__renderingLog = [];
document.getElementById("animated").addEventListener(
  "animationstart",
  () => __renderingLog.push("animation")
);
document.addEventListener("scroll", () => __renderingLog.push("scroll"));
document.addEventListener("scrollend", () => __renderingLog.push("scrollend"));
document.body.style.height = "200vh";
scrollTo(0, 12);
"queued"
"#,
    )
    .expect("animation and scroll producers should run");

    assert!(
        !vm.has_ready_timeout(),
        "neither rendering operation may manufacture a PageTimer"
    );
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .expect("shared rendering opportunity")
    );
    assert_eq!(
        vm.eval("__renderingLog.join('|')").unwrap(),
        "scroll|scrollend|animation"
    );
    assert!(
        !vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .expect("drained rendering source should remain usable")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn scroll_handler_reentrancy_queues_a_new_turn_and_checkpoints_before_scrollend() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://scroll-reentrant-update.test/");

    vm.eval(
        r#"
globalThis.__scrollLog = [];
globalThis.__didReenterScroll = false;
document.addEventListener("scroll", () => {
  __scrollLog.push("scroll:" + scrollY);
  Promise.resolve().then(() => __scrollLog.push("microtask:" + scrollY));
  if (!__didReenterScroll) {
    __didReenterScroll = true;
    scrollTo(0, 20);
  }
});
document.addEventListener("scrollend", () => __scrollLog.push("scrollend:" + scrollY));
document.body.style.height = "200vh";
scrollTo(0, 10);
"queued"
"#,
    )
    .expect("reentrant scroll fixture should initialize");

    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .expect("first rendering update should run")
    );
    assert_eq!(
        vm.eval("__scrollLog.join('|')")
            .expect("first-turn log should be readable"),
        "scroll:10|microtask:20|scrollend:20",
        "the scroll checkpoint runs before the next event in the frozen batch"
    );

    assert!(
        vm.run_animation_frame_for_test(&loader)
            .await
            .expect("reentrant rendering update should run at the next deadline"),
        "scrolling from a handler must become a distinct subsequent turn"
    );
    assert_eq!(
        vm.eval("__scrollLog.join('|')")
            .expect("second-turn log should be readable"),
        "scroll:10|microtask:20|scrollend:20|scroll:20|microtask:20|scrollend:20"
    );
    assert!(!vm.has_ready_timeout());
}

#[tokio::test(flavor = "current_thread")]
async fn throwing_scroll_handler_does_not_abort_scrollend_or_the_task_checkpoint() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://scroll-listener-error.test/");

    vm.eval(
        r#"
globalThis.__scrollErrorLog = [];
document.addEventListener("scroll", () => {
  __scrollErrorLog.push("scroll");
  Promise.resolve().then(() => __scrollErrorLog.push("microtask"));
  throw new Error("expected scroll listener failure");
});
document.addEventListener("scrollend", () => __scrollErrorLog.push("scrollend"));
document.body.style.height = "200vh";
scrollTo(0, 10);
"queued"
"#,
    )
    .expect("throwing scroll-listener fixture should initialize");

    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .expect("listener failure must not abort the rendering turn")
    );
    assert_eq!(
        vm.eval("__scrollErrorLog.join('|')")
            .expect("listener-error log should remain readable"),
        "scroll|microtask|scrollend",
        "public listener errors must not suppress later pending events or the host-task checkpoint"
    );
    assert!(!vm.has_ready_timeout());
}

#[tokio::test(flavor = "current_thread")]
async fn scroll_handler_document_open_delivers_pending_scrollend_to_new_listeners() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://scroll-handler-replacement.test/");

    vm.eval(
        r#"
globalThis.__scrollReplacementLog = [];
document.addEventListener("scroll", () => {
  __scrollReplacementLog.push("retired-scroll");
  document.open();
  document.write(`<!doctype html><script>
    document.addEventListener("scrollend", () => {
      globalThis.__scrollReplacementLog.push("replacement-scrollend");
    });
  <\/script>`);
  document.close();
});
document.addEventListener("scrollend", () => {
  __scrollReplacementLog.push("retired-scrollend");
});
document.body.style.height = "200vh";
scrollTo(0, 10);
"queued"
"#,
    )
    .expect("scroll replacement fixture should initialize");

    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .expect("rendering update should dispatch the retired Document scroll")
    );
    assert_eq!(
        vm.eval("__scrollReplacementLog.join('|')")
            .expect("replacement scroll log should remain readable"),
        "retired-scroll|replacement-scrollend",
        "document.open replaces listeners but preserves the pending scrollend"
    );
    assert!(!vm.has_ready_timeout());
}

#[tokio::test(flavor = "current_thread")]
async fn unchanged_window_scroll_position_queues_neither_rendering_work_nor_timer() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://scroll-no-change.test/");

    vm.eval(
        r#"
globalThis.__scrollEvents = 0;
document.addEventListener("scroll", () => __scrollEvents++);
document.addEventListener("scrollend", () => __scrollEvents++);
scrollTo(0, 0);
scrollBy(100, 100);
"unchanged"
"#,
    )
    .expect("unchanged scroll should evaluate");

    assert!(!vm.has_ready_timeout());
    assert!(
        !vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .expect("empty rendering source should remain usable")
    );
    assert_eq!(
        vm.eval("String(__scrollEvents)")
            .expect("event count should be readable"),
        "0"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn child_document_scroll_dispatches_in_its_exact_default_context() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm =
        new_storage_page_task_executor_test_vm("https://child-scroll-rendering-update.test/");

    vm.eval(
        r#"
globalThis.__topScrollEvents = 0;
document.addEventListener("scroll", () => __topScrollEvents++);
document.addEventListener("scrollend", () => __topScrollEvents++);
const root = document.documentElement || document.appendChild(document.createElement("html"));
const body = document.body || root.appendChild(document.createElement("body"));
const frame = document.createElement("iframe");
body.appendChild(frame);
void frame.contentWindow;
"child-created"
"#,
    )
    .expect("initial child Document should be created");
    for turn in [
        ChildFrameSemanticTurnKind::NavigationCommit,
        ChildFrameSemanticTurnKind::DocumentLifecycle,
        ChildFrameSemanticTurnKind::HostLoad,
    ] {
        assert!(
            !vm.run_one_child_frame_task_executor_turn(turn, &loader)
                .await
                .expect("initial about:blank child task probe should succeed"),
            "the synchronous initial about:blank child must not leave {turn:?} work"
        );
    }
    assert!(
        vm.run_one_child_frame_task_executor_turn(
            ChildFrameSemanticTurnKind::RealmMaterialization,
            &loader,
        )
        .await
        .expect("child realm materialization turn should succeed"),
        "child Window exposure should retain one production realm-materialization task"
    );
    let child_context_id = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .map(|realm| realm.context_id)
        .next()
        .expect("child scroll default context should be materialized");
    vm.finish_initial_document_reveals_for_setup(&loader)
        .await
        .expect("initial child rendering opportunity");

    vm.eval_in_child_default_context(
        child_context_id,
        r#"
globalThis.__childScrollLog = [];
document.addEventListener("scroll", () => __childScrollLog.push("scroll:" + scrollY));
document.addEventListener("scrollend", () => __childScrollLog.push("scrollend:" + scrollY));
document.body.style.height = "200vh";
scrollTo(0, 15);
"queued-child"
"#,
    )
    .expect("child scroll should enter the rendering source");

    assert!(!vm.has_ready_timeout());
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .expect("child rendering update should run")
    );
    assert_eq!(
        vm.eval_in_child_default_context(child_context_id, "__childScrollLog.join('|')")
            .expect("child scroll log should remain readable"),
        "scroll:15|scrollend:15"
    );
    assert_eq!(
        vm.eval("String(__topScrollEvents)")
            .expect("top Document scroll count should remain readable"),
        "0",
        "a child rendering update must not retarget its events to the top Document"
    );
}

fn emulation_viewport(width: u32) -> crate::protocol_types::ViewportSurface {
    crate::protocol_types::ViewportSurface {
        inner_width: width,
        inner_height: 600,
        outer_width: 1920,
        outer_height: 1080,
        device_pixel_ratio: 1.0,
        screen_width: 1920,
        screen_height: 1080,
        screen_avail_width: 1920,
        screen_avail_height: 1040,

        ..Default::default()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn environment_updates_defer_and_coalesce_resize_and_media_notifications() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://environment-turn.test/");
    vm.set_viewport_surface_for_bootstrap(Some(emulation_viewport(640)));
    vm.eval(
        r#"
        globalThis.events = [];
        globalThis.widthQuery = matchMedia('(min-width: 800px)');
        globalThis.darkQuery = matchMedia('(prefers-color-scheme: dark)');
        const record = name => events.push([name, innerWidth, visualViewport.width,
            widthQuery.matches, darkQuery.matches].join(':'));
        addEventListener('resize', () => record('window'));
        visualViewport.addEventListener('resize', () => record('visual'));
        widthQuery.addEventListener('change', () => record('width'));
        darkQuery.addEventListener('change', () => record('dark'));
        'ready'
    "#,
    )
    .unwrap();
    vm.set_viewport_surface(Some(emulation_viewport(800)))
        .unwrap();
    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
        color_scheme: Some("dark".to_owned()),
        ..Default::default()
    });
    vm.set_viewport_surface(Some(emulation_viewport(900)))
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "");
    assert_eq!(
        vm.eval(
            "[innerWidth, visualViewport.width, widthQuery.matches, darkQuery.matches].join(':')"
        )
        .unwrap(),
        "900:900:true:true"
    );
    // A list created after the change already has the current match result.
    vm.eval("matchMedia('(min-width: 800px)').addEventListener('change', () => events.push('late')); 'ready'").unwrap();
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "window:900:900:true:true|visual:900:900:true:true|width:900:900:true:true|dark:900:900:true:true"
    );
    assert!(
        !vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    vm.set_viewport_surface(Some(emulation_viewport(900)))
        .unwrap();
    assert!(
        !vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn environment_screen_changes_report_media_without_resizing_the_viewport() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://screen-media-turn.test/");
    vm.set_viewport_surface_for_bootstrap(Some(emulation_viewport(800)));
    vm.eval(r#"
        globalThis.events = [];
        addEventListener('resize', () => events.push('window'));
        visualViewport.addEventListener('resize', () => events.push('visual'));
        matchMedia('(device-width: 1000px)').addEventListener('change', e => events.push('screen:' + e.matches));
        matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => events.push('dark'));
        'ready'
    "#).unwrap();
    let mut surface = emulation_viewport(800);
    surface.screen_width = 1000;
    surface.screen_avail_width = 1000;
    vm.set_viewport_surface(Some(surface)).unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "");
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(vm.eval("events.join('|')").unwrap(), "screen:true");
    // A change stays queued across a round trip and reports the final match once.
    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
        color_scheme: Some("dark".to_owned()),
        ..Default::default()
    });
    vm.set_emulated_media(&Default::default());
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(vm.eval("events.join('|')").unwrap(), "screen:true|dark");
    vm.set_viewport_surface(Some(emulation_viewport(800)))
        .unwrap();
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "screen:true|dark|screen:false"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn environment_resize_preserves_window_notifications_across_open() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://environment-replacement.test/");
    vm.set_viewport_surface_for_bootstrap(Some(emulation_viewport(640)));
    vm.eval(
        r#"
        globalThis.events = [];
        addEventListener('resize', () => {
            events.push('resize');
            document.open(); document.write('<!doctype html><p>replacement</p>'); document.close();
            visualViewport.addEventListener('resize', () => events.push('visual-new'));
        });
        visualViewport.addEventListener('resize', () => events.push('visual'));
        matchMedia('(min-width: 800px)').addEventListener('change', () => events.push('media'));
        'ready'
    "#,
    )
    .unwrap();
    vm.set_viewport_surface(Some(emulation_viewport(800)))
        .unwrap();
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "resize|visual|visual-new|media"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn environment_media_and_visibility_changes_reach_existing_child_documents() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://child-environment.test/");
    vm.eval(r#"
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        const frame = document.createElement('iframe'); body.appendChild(frame); void frame.contentWindow;
        'ready'
    "#).unwrap();
    assert!(
        vm.run_one_child_frame_task_executor_turn(
            ChildFrameSemanticTurnKind::RealmMaterialization,
            &loader
        )
        .await
        .unwrap()
    );
    let child_id = vm
        .live_child_default_runtime_realm_inventory()
        .into_iter()
        .next()
        .unwrap()
        .context_id;
    vm.finish_initial_document_reveals_for_setup(&loader)
        .await
        .expect("initial child rendering opportunity");
    vm.eval_in_child_default_context(child_id, r#"
        globalThis.events = [];
        matchMedia('(prefers-color-scheme: dark)').addEventListener('change', e => events.push('dark:' + e.matches));
        document.addEventListener('visibilitychange', () => events.push('hidden:' + document.hidden));
        'ready'
    "#).unwrap();
    vm.set_emulated_media(&crate::protocol_types::EmulatedMediaOverrides {
        color_scheme: Some("dark".to_owned()),
        ..Default::default()
    });
    vm.set_document_activity(moli_page_types::DocumentActivity::new(false, false))
        .unwrap();
    assert!(
        vm.next_rendering_deadline().is_none(),
        "hidden media changes must not drive frames"
    );
    assert_eq!(
        vm.eval_in_child_default_context(child_id, "events.join('|')")
            .unwrap(),
        ""
    );
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm.eval_in_child_default_context(child_id, "events.join('|')")
            .unwrap(),
        "hidden:true"
    );
    vm.set_document_activity(moli_page_types::DocumentActivity::new(true, true))
        .unwrap();
    // Window activity tasks run even while hidden. Media reports resume
    // with the next visible rendering opportunity.
    for _ in 0..2 {
        assert!(
            vm.run_one_rendering_update_executor_turn(&loader)
                .await
                .unwrap()
        );
    }
    assert!(vm.run_animation_frame_for_test(&loader).await.unwrap());
    assert_eq!(
        vm.eval_in_child_default_context(child_id, "events.join('|')")
            .unwrap(),
        "hidden:true|hidden:false|dark:true"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn document_visibility_properties_agree_through_activity_transitions() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://visibility.test/");
    vm.eval(
        r#"
        globalThis.seen = [];
        const detached = document.implementation.createHTMLDocument();
        const record = () => seen.push([
            document.hidden, document.visibilityState,
            detached.hidden, detached.visibilityState
        ].join("/"));
        record();
        document.addEventListener("visibilitychange", record);
    "#,
    )
    .unwrap();
    for visible in [false, true] {
        vm.set_document_activity(moli_page_types::DocumentActivity::new(visible, visible))
            .unwrap();
        assert!(
            vm.run_one_rendering_update_executor_turn(&loader)
                .await
                .unwrap()
        );
    }
    assert_eq!(
        vm.eval("seen.join('|')").unwrap(),
        "false/visible/true/hidden|true/hidden/true/hidden|false/visible/true/hidden"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn system_focus_events_reach_the_selected_child_once_and_preserve_its_selection() {
    use moli_page_types::DocumentActivity;

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://system-focus.test/");
    vm.eval(
        r#"
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        const frame = body.appendChild(document.createElement('iframe'));
        const child = frame.contentDocument;
        const childWindow = frame.contentWindow;
        child.body.innerHTML = '<input value="selection">';
        const input = child.querySelector('input');
        input.focus();
        input.setSelectionRange(1, 4);

        const events = [];
        const record = event => {
            const target = event.target === childWindow ? 'child' : event.target.localName;
            const prototype = Object.getPrototypeOf(event);
            const expectedEvent = event.target === childWindow
                ? prototype === childWindow.Event.prototype && !('relatedTarget' in event) && !('view' in event)
                : prototype === childWindow.FocusEvent.prototype && event.relatedTarget === null && event.view === childWindow;
            events.push([target, event.type, event.isTrusted, expectedEvent,
                         document.hasFocus(), child.hasFocus(), child.activeElement === input].join(':'));
        };
        for (const type of ['focus', 'blur']) {
            window.addEventListener(type, () => events.push('top:' + type));
            childWindow.addEventListener(type, record);
        }
        for (const type of ['focus', 'focusin', 'blur', 'focusout']) input.addEventListener(type, record);
        child.addEventListener('visibilitychange', () => events.push(child.visibilityState));
        "#,
    )
    .unwrap();

    vm.set_document_activity(DocumentActivity::new(false, true))
        .unwrap();
    vm.set_document_activity(DocumentActivity::new(false, false))
        .unwrap();
    while vm
        .run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap()
    {}

    vm.set_document_activity(DocumentActivity::default())
        .unwrap();
    vm.set_document_activity(DocumentActivity::default())
        .unwrap();
    while vm
        .run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap()
    {}

    assert_eq!(
        vm.eval("events.concat(input.selectionStart, input.selectionEnd).join('|')")
            .unwrap(),
        concat!(
            "input:blur:true:true:false:false:true|",
            "input:focusout:true:true:false:false:true|",
            "child:blur:true:true:false:false:true|hidden|visible|",
            "child:focus:true:true:true:true:true|",
            "input:focus:true:true:true:true:true|",
            "input:focusin:true:true:true:true:true|1|4",
        )
    );
}

#[tokio::test(flavor = "current_thread")]
async fn activity_events_observe_each_focus_and_visibility_transition() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://activity-events.test/");
    vm.eval(r#"
        globalThis.events=[];
        const record=event=>events.push([event.type,document.visibilityState,document.hasFocus()].join(':'));
        addEventListener('focus',record);addEventListener('blur',record);
        document.addEventListener('visibilitychange',record);
        'ready'
    "#).unwrap();
    vm.set_document_activity(moli_page_types::DocumentActivity::new(false, false))
        .unwrap();
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "blur:visible:false|visibilitychange:hidden:false"
    );
    vm.set_document_activity(moli_page_types::DocumentActivity::new(true, true))
        .unwrap();
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "blur:visible:false|visibilitychange:hidden:false|visibilitychange:visible:false|focus:visible:true"
    );
    assert_eq!(
        vm.eval("[document.visibilityState,document.hasFocus()].join(':')")
            .unwrap(),
        "visible:true"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn activity_blur_document_replacement_skips_old_visibility_and_keeps_final_state() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://activity-replacement.test/");
    vm.eval(
        r#"
        globalThis.events=[];
        addEventListener('blur',()=>{
            events.push('blur:'+document.visibilityState);
            document.open();document.write('<p>replacement</p>');document.close();
        });
        document.addEventListener('visibilitychange',()=>events.push('retired'));
        'ready'
    "#,
    )
    .unwrap();
    vm.set_document_activity(moli_page_types::DocumentActivity::new(false, false))
        .unwrap();
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(vm.eval("events.join('|')").unwrap(), "blur:visible");
    assert_eq!(
        vm.eval("[document.visibilityState,document.hasFocus()].join(':')")
            .unwrap(),
        "hidden:false"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn fullscreen_errors_resolve_original_elements_in_one_rendering_update() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://fullscreen.test/");
    vm.eval(
        r#"
        const root = document.documentElement ?? document.appendChild(document.createElement('html'));
        const inserted = document.createElement('div');
        const removed = root.appendChild(document.createElement('div'));
        const firstDetached = document.createElement('div');
        const secondDetached = document.createElement('div');
        globalThis.targets = [];
        globalThis.rejections = [];
        document.onfullscreenerror = event => {
            const target = event.target === inserted ? 'inserted'
                : event.target === document ? 'document' : 'unexpected';
            targets.push(event.isTrusted && event.bubbles && event.composed ? target : 'bad event');
        };
        for (const element of [inserted, removed, firstDetached, firstDetached, secondDetached]) {
            element.requestFullscreen().catch(error => rejections.push(error.name));
        }
        root.appendChild(inserted);
        removed.remove();
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("rejections.length === 5 && rejections.every(name => name === 'TypeError') && targets.length === 0")
            .unwrap(),
        "true"
    );
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(
        vm.eval("targets.join('|')").unwrap(),
        "inserted|document|document|document"
    );
    assert!(
        !vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
}

#[test]
fn fullscreen_reports_only_permissions_policy_denials() {
    let url = url::Url::parse("https://fullscreen.test/policy").unwrap();
    let mut vm = new_storage_test_vm(url.as_str());
    vm.eval(r#"
        globalThis.reports = new ReportingObserver(() => {}, {types: ['permissions-policy-violation']});
        reports.observe();
        globalThis.target = document.createElement('div');
        (document.documentElement || document.appendChild(document.createElement('html'))).append(target);
        target.requestFullscreen().catch(() => {});
    "#).unwrap();
    assert_eq!(vm.eval("reports.takeRecords().length").unwrap(), "0");

    vm.set_main_navigation_policy_container(
        crate::document_runtime::DocumentPolicyContainer::from_navigation_response_headers(
            &[("permissions-policy".into(), b"fullscreen=()".to_vec())],
            &url,
        ),
    );
    assert_eq!(
        vm.eval(r#"
            (() => {
                document.createElement('div').requestFullscreen().catch(() => {});
                target.requestFullscreen().catch(() => {});
                const records = reports.takeRecords();
                const {type, url, body} = records[0];
                return [records.length, type, url, body instanceof PermissionsPolicyViolationReportBody,
                    body instanceof ReportBody, body.featureId, body.disposition, body.toJSON().featureId,
                    typeof body.lineNumber, typeof body.columnNumber].join('|');
            })()
        "#).unwrap(),
        "1|permissions-policy-violation|https://fullscreen.test/policy|true|true|fullscreen|enforce|fullscreen|number|number"
    );
}

#[test]
fn fullscreen_handlers_are_idl_properties_without_content_handlers() {
    let mut vm = new_storage_test_vm("https://fullscreen.test/");
    assert_eq!(
        vm.eval(
            r#"
        (() => {
            const root = document.documentElement ?? document.appendChild(document.createElement('html'));
            const element = root.appendChild(document.createElement('div'));
            const calls = [];
            globalThis.fullscreenInlineCalls = 0;
            for (const type of ['fullscreenerror', 'fullscreenchange']) {
                const name = 'on' + type;
                if (!(name in element) || !(name in document) || name in window) return false;
                element.setAttribute(name, 'fullscreenInlineCalls++');
                if (element[name] !== null) return false;
                element.dispatchEvent(new Event(type, {bubbles: true}));
                element[name] = () => calls.push('element:' + type);
                document[name] = () => calls.push('document:' + type);
                element.setAttribute(name, 'fullscreenInlineCalls += 2');
                element.removeAttribute(name);
                element.dispatchEvent(new Event(type, {bubbles: true}));
            }
            return fullscreenInlineCalls === 0 && calls.join('|');
        })()
        "#,
        )
        .unwrap(),
        "element:fullscreenerror|document:fullscreenerror|element:fullscreenchange|document:fullscreenchange"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn removing_a_disabled_child_discards_pending_focus_work() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://focus-fixup-owner.test/");
    vm.eval(
        r#"
const root = document.documentElement || document.appendChild(document.createElement('html'));
const body = document.body || root.appendChild(document.createElement('body'));
globalThis.__focusFixupLifecycle = [];
document.body.innerHTML = '<iframe id="retired"></iframe><button id="parent-focus">parent</button>';
const retired = document.getElementById('retired');
const child = retired.contentWindow;
child.document.body.innerHTML = '<button id="child-focus">child</button>';
const childFocus = child.document.getElementById('child-focus');
childFocus.focus();
childFocus.disabled = true;
childFocus.addEventListener('blur', () => __focusFixupLifecycle.push('child-blur'));
child.requestAnimationFrame(() => __focusFixupLifecycle.push('retired-child-frame'));
retired.remove();
document.getElementById('parent-focus').focus();
__focusFixupLifecycle.length = 0;
"#,
    )
    .expect("retire a child with focus fixup and callbacks pending");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("retired child work should be discarded");
    assert_eq!(vm.eval("__focusFixupLifecycle.join('|')").unwrap(), "");
    assert_eq!(
        vm.eval("document.activeElement.id").unwrap(),
        "parent-focus"
    );
}
