use super::*;
use crate::network::ResourceRequestClient;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn svg_smil_conditional_processing_selects_and_updates_the_timed_subtree() {
    let loader_for_languages = |languages: &str| {
        let mut config = moli_fetch::FetchConfig::default();
        config.set_browser_identity(moli_browser_profile::BrowserIdentityProfile::new(
            "Moli SVG test",
            languages,
        ));
        ResourceRequestClient::new(&config).unwrap()
    };

    let loader = loader_for_languages("fr-CA, en;q=0.8");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://svg-conditional-processing.test/",
        &loader,
    );
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    assert_eq!(
        vm.eval(r##"
          (() => {
          document.body.innerHTML = `<button id="control"></button><svg>
            <rect id="target" x="5" y="7" width="100"/>
            <g systemLanguage="fr">
              <set id="blocked" href="#target" attributeName="y" to="70" dur="20s"/>
            </g>
            <set id="unsupported" requiredExtensions="http://www.w3.org/1999/xhtml urn:unsupported"
                 href="#target" attributeName="y" to="75" begin="indefinite" dur="20s"/>
            <set href="#target" attributeName="width" to="200" begin="blocked.begin"/>
            <switch id="choice">
              <title>Language alternatives</title>
              <set id="fallback" href="#target" attributeName="x" to="15" begin="control.pulse" dur="20s"/>
              <set id="prefix" systemLanguage="fr-CA-x-local" href="#target"
                   attributeName="x" to="25" begin="control.pulse" dur="20s"/>
              <set id="exact" systemLanguage=" Fr-ca "
                   requiredExtensions="http://www.w3.org/1999/xhtml http://www.w3.org/1998/Math/MathML"
                   href="#target" attributeName="x" to="35" begin="control.pulse" dur="20s"/>
              <set id="english" systemLanguage="en" href="#target"
                   attributeName="x" to="45" begin="control.pulse" dur="20s"/>
            </switch>
          </svg>`;
          globalThis.get = id => document.getElementById(id);
          globalThis.fire = () => get('control').dispatchEvent(new Event('pulse'));
          globalThis.timingEvents = [];
          for (const animation of document.querySelectorAll('set')) {
              animation.addEventListener('beginEvent', () => timingEvents.push(animation.id));
          }
          const svg = document.querySelector('svg');
          svg.pauseAnimations();
          svg.setCurrentTime(2);
          get('unsupported').beginElement();
          fire();
          const target = get('target');
          return [target.x.animVal.value, target.y.animVal.value, target.width.animVal.value,
                  get('blocked').targetElement === target].join('|');
          })()
        "##).unwrap(),
        "35|7|100|true"
    );
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("timingEvents.join(',')").unwrap(), "exact");
    assert_eq!(
        vm.eval(
            r#"
          (() => {
            const target = get('target');
            const blocker = document.createElementNS('http://www.w3.org/2000/svg', 'g');
            blocker.setAttribute('systemLanguage', 'fr-CA');
            get('choice').prepend(blocker);
            fire();
            const duringBlock = target.x.animVal.value;
            blocker.remove();
            const afterRemoval = target.x.animVal.value;
            get('exact').setAttributeNS('urn:test', 'test:systemLanguage', '');
            fire();
            const namespaced = target.x.animVal.value;
            get('exact').systemLanguage.clear();
            fire();
            return [duringBlock, afterRemoval, namespaced, target.x.animVal.value].join('|');
          })()
        "#
        )
        .unwrap(),
        "5|5|35|25"
    );
    let english = loader_for_languages("en");
    vm.replace_document_resource_runtime(&english);
    assert_eq!(
        vm.eval("fire(); get('target').x.animVal.value").unwrap(),
        "45"
    );
}

#[test]
fn svg_eventbase_respects_listener_order_and_rebinds_its_named_source() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-eventbase.test/");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    assert_eq!(vm.eval(r#"
        (() => {
            document.body.innerHTML = '<div id="control"><span></span></div><div id="blocked"></div>';
            const get = id => document.getElementById(id);
            get('blocked').addEventListener('pulse', event => event.stopImmediatePropagation());
            document.body.insertAdjacentHTML('beforeend', `<svg>
                <rect id="rect" x="5">
                    <set id="main-animation" attributeName="x" to="10" begin="control.pulse + 1s" end="control.stop"/>
                    <set id="blocked-animation" attributeName="x" to="25" begin="blocked.pulse"/>
                </rect>
            </svg>`);
            const svg = document.querySelector('svg');
            const x = get('rect').x.animVal;
            const start = id => { try { return get(id).getStartTime(); } catch { return null; } };
            const fire = (node, bubbles = false, type = 'pulse') => node.dispatchEvent(new Event(type, {bubbles}));
            svg.pauseAnimations();
            svg.setCurrentTime(0);
            fire(get('blocked'));
            fire(get('control').firstElementChild);
            if (start('blocked-animation') !== null || start('main-animation') !== null) return 'propagation';
            get('control').addEventListener('pulse', event => event.stopImmediatePropagation());
            document.body.insertAdjacentHTML('beforeend', '<div id="unrelated"></div>');
            const previousControl = get('control');
            fire(previousControl.firstElementChild, true);
            if (start('main-animation') !== 1) return 'listener order';
            svg.setCurrentTime(1.25);
            if (x.value !== 10) return 'begin';
            fire(previousControl, false, 'stop');
            if (x.value !== 5) return 'end';
            previousControl.remove();
            document.body.insertAdjacentHTML('beforeend', '<div id="control"></div>');
            svg.setCurrentTime(2);
            fire(previousControl);
            if (start('main-animation') !== null) return 'detached source';
            fire(get('control'));
            return start('main-animation') === 3 ? 'ok' : 'rebound source';
        })()
        "#).unwrap(), "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_repeat_eventbase_observes_its_boundary_without_a_dom_listener() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-qualified-repeat.test/");
    vm.eval(
        r#"
        document.body.innerHTML = `<svg><rect id="target" x="5">
            <set id="source" attributeName="y" to="10" dur="1s" repeatCount="4"/>
            <set id="dependent" attributeName="x" to="10" begin="source.repeat(2) - 250ms"/>
        </rect></svg>`;
        globalThis.svg = document.querySelector('svg');
        globalThis.target = document.getElementById('target');
        globalThis.dependent = document.getElementById('dependent');
        svg.pauseAnimations();
        "#,
    )
    .unwrap();
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    assert_eq!(
        vm.eval("svg.setCurrentTime(2.5); target.x.animVal.value")
            .unwrap(),
        "5"
    );
    vm.eval("svg.setCurrentTime(0); svg.unpauseAnimations()")
        .unwrap();
    let context = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context, |_, host_ptr| {
        unsafe { &*host_ptr }.advance_svg_clocks_for_test(std::time::Duration::from_millis(2_500));
        Ok(())
    })
    .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("[dependent.getStartTime(), target.x.animVal.value].join('|')")
            .unwrap(),
        "1.75|10"
    );
}

#[test]
fn svg_smil_paint_uses_the_sampled_color_and_cascades_to_descendants() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-animation-paint.test/");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    assert_eq!(
        vm.eval(r#"
            (() => {
                document.body.innerHTML = `<svg>
                    <g id="group" fill="red" color="green">
                        <animate attributeName="color" from="green" to="blue" dur="4s"/>
                        <set id="paint" attributeName="fill" to="currentColor" begin="1s"/>
                        <rect id="inherited" color="lime"/>
                        <rect id="important" style="fill: yellow !important">
                            <set attributeName="fill" to="orange"/>
                            <animate attributeName="opacity" values="0; 1" keyTimes="0; 1;" dur="4s"/>
                        </rect>
                    </g>
                </svg>`;
                const svg = document.querySelector('svg');
                const find = id => document.getElementById(id);
                const inherited = getComputedStyle(find('inherited'));
                svg.pauseAnimations();
                svg.setCurrentTime(0);
                if (inherited.fill !== 'rgb(255, 0, 0)') return 'base fill';
                svg.setCurrentTime(2);
                if (inherited.fill !== 'rgb(0, 64, 128)') return 'inherited ' + inherited.fill;
                const important = getComputedStyle(find('important'));
                if (important.fill !== 'rgb(255, 255, 0)' || important.opacity !== '0.5') {
                    return 'cascade ' + important.fill + ' ' + important.opacity;
                }
                if (find('group').getAttribute('fill') !== 'red') return 'authored fill';
                find('paint').setAttribute('attributeName', 'stroke');
                if (inherited.fill !== 'rgb(255, 0, 0)' || inherited.stroke !== 'rgb(0, 64, 128)') {
                    return 'retarget ' + inherited.fill + ' ' + inherited.stroke;
                }
                svg.setCurrentTime(0);
                return inherited.stroke === 'none' ? 'ok' : 'rewind ' + inherited.stroke;
            })()
            "#)
        .unwrap(),
        "ok"
    );
}

#[test]
fn svg_syncbase_resolves_offsets_and_keeps_announced_times_after_source_removal() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-syncbase-dependencies.test/");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                document.body.innerHTML =
                    '<svg>' +
                      '<set id="base.source" attributeName="x" begin="4s" dur="4s" to="0"/>' +
                      '<set id="stop" attributeName="y" begin="12s" dur="1s" to="0"/>' +
                      '<rect id="dependent" x="10"><set attributeName="x" to="100" ' +
                        'begin="base\\.source.end - 5s" end="stop.begin"/></rect>' +
                      '<rect id="alternating">' +
                        '<set id="a" attributeName="x" to="100" begin="0; b.end" dur="1s"/>' +
                        '<set id="b" attributeName="y" to="100" begin="a.end" dur="1s"/>' +
                      '</rect>' +
                      '<rect id="backwards">' +
                        '<set id="c" attributeName="x" to="100" begin="1s; d.begin - 0.5s" dur="1s"/>' +
                        '<set id="d" attributeName="y" to="100" begin="c.begin - 0.5s" dur="1s"/>' +
                      '</rect>' +
                    '</svg>';
                const svg = document.querySelector('svg');
                const animated = svg.querySelector('#dependent').x.animVal;
                const alternating = svg.querySelector('#alternating');
                svg.pauseAnimations();
                svg.setCurrentTime(2);
                if (animated.value !== 10 ||
                    svg.querySelector('#dependent set').getStartTime() !== 3) return 'lookahead';
                document.getElementById('base.source').remove();
                svg.setCurrentTime(3.25);
                if (animated.value !== 100) return 'retained begin';
                svg.querySelector('#stop').beginElementAt(1);
                svg.setCurrentTime(4.5);
                if (animated.value !== 10) return 'dependent end';
                for (const [time, x, y] of [[5.25, 0, 100], [0.25, 100, 0], [4.25, 100, 0]]) {
                    svg.setCurrentTime(time);
                    if (alternating.x.animVal.value !== x ||
                        alternating.y.animVal.value !== y) return 'cycle ' + time;
                }
                const backwards = svg.querySelector('#backwards');
                svg.setCurrentTime(0.25);
                if (backwards.x.animVal.value || backwards.y.animVal.value) return 'backwards feedback';
                svg.setCurrentTime(0.75);
                if (backwards.x.animVal.value || backwards.y.animVal.value !== 100) return 'negative offset';
                return 'ok';
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn native_time_events_preserve_brands_realms_and_legacy_argument_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-time-event.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    let context = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context, |scope, _| {
        let event = crate::context_bootstrap::construct_svg_time_event(
            scope,
            moli_svg::SvgAnimationEventKind::Repeat(4294967295.0),
        )
        .unwrap();
        let global = scope.get_current_context().global(scope);
        assert_eq!(
            global.create_data_property(
                scope,
                crate::util::v8str(scope, "nativeTimeEvent").into(),
                event.into()
            ),
            Some(true)
        );
        let handler = crate::util::new_null_prototype_object(scope);
        let proxy = v8::Proxy::new(scope, event, handler).unwrap();
        moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
        assert!(crate::web_api_interfaces::TimeEvent::is_instance(
            scope,
            proxy.into()
        ));
        assert_eq!(
            global.create_data_property(
                scope,
                crate::util::v8str(scope, "nativeTimeEventProxy").into(),
                proxy.into()
            ),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(include_str!("svg_smil_time_event_brand.js"))
            .unwrap(),
        "time-event:ok"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_pending_seek_at_document_begin_does_not_replay_finished_intervals() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-pending-seek-events.test/");
    vm.eval(r#"document.body.innerHTML='<svg><set id="first" begin="5s" dur="1s" repeatCount="2"/><set id="second" begin="9s" dur="11s"/></svg>'; globalThis.svg=document.querySelector('svg'); globalThis.events=[];
        for(const animation of document.querySelectorAll('set')) for(const type of ['beginEvent','repeatEvent','endEvent']) animation.addEventListener(type,event=>events.push(animation.id+':'+event.type));
        svg.pauseAnimations(); svg.setCurrentTime(10);"#).unwrap();
    assert_eq!(vm.eval("svg.getCurrentTime()").unwrap(), "0");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "second:beginEvent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_seeking_events_are_deferred_and_do_not_replay_skipped_intervals() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-seeking-events.test/");
    vm.eval(r#"document.body.innerHTML='<svg><set id="first" begin="5s" dur="1s" repeatCount="2"/><set id="second" begin="9s" dur="11s"/></svg>'; globalThis.svg=document.querySelector('svg'); globalThis.events=[];
        for(const animation of document.querySelectorAll('set')) for(const type of ['beginEvent','repeatEvent','endEvent']) animation.addEventListener(type,event=>events.push(animation.id+':'+event.type+':'+event.detail));"#).unwrap();
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.eval("svg.pauseAnimations(); svg.setCurrentTime(10)")
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "");
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "second:beginEvent:0");
    vm.eval("events.length=0; svg.setCurrentTime(5.5)").unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "second:endEvent:0|first:beginEvent:0"
    );
    vm.eval("events.length=0; svg.setCurrentTime(6.5)").unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_time_events_progress_without_author_timers_or_frame_callbacks() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-autonomous-events.test/");
    vm.eval(r#"document.body.innerHTML='<svg><set id="animation" begin="0s" dur="0.02s" repeatCount="2"/></svg>'; globalThis.events=[];
        for(const type of ['beginEvent','repeatEvent','endEvent']) animation.addEventListener(type,event=>events.push([event.type,event.detail,event.isTrusted,event instanceof TimeEvent,event.view===window].join(':')));"#).unwrap();
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "beginEvent:0:true:true:true|repeatEvent:1:true:true:true|endEvent:0:true:true:true"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_time_events_stop_when_a_listener_replaces_its_document() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-retired-events.test/");
    vm.eval(r#"document.body.innerHTML='<svg><set id="first" begin="0s" dur="0.01s" repeatCount="2"/><set id="second" begin="0s" dur="0.01s"/></svg>'; globalThis.events=[];
        for(const animation of document.querySelectorAll('set')) for(const type of ['beginEvent','repeatEvent','endEvent']) animation.addEventListener(type,event=>events.push(animation.id+':'+event.type));
        first.onbegin=()=>{document.open();document.write('<!doctype html><body id="replacement"></body>');document.close();};"#).unwrap();
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "first:beginEvent");
    assert_eq!(vm.eval("document.body.id").unwrap(), "replacement");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_timing_events_skip_unobserved_repetitions_without_losing_the_end() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm("https://svg-unobserved-repeat-events.test/");
    vm.eval(r#"document.body.innerHTML='<svg><set id="animation" begin="0s" dur="0.000000000001s" repeatCount="1000000000000000000" end="0.01s"/></svg>'; globalThis.events=[];
        animation.onbegin=()=>events.push('begin'); animation.onend=()=>events.push('end');"#).unwrap();
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "begin|end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_begin_handler_microtasks_can_install_repeat_handlers() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm("https://svg-repeat-handler-checkpoint.test/");
    vm.eval(r#"document.body.innerHTML='<svg><set id="animation" begin="0s" dur="0.01s" repeatCount="3"/></svg>'; globalThis.events=[];
        animation.onbegin=()=>queueMicrotask(()=>{animation.onrepeat=event=>events.push(event.detail);}); animation.onend=()=>events.push('end');"#).unwrap();
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "1|2|end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_boundaries_crossed_during_a_handler_still_schedule_a_rendering_wake() {
    fn advance_clock(
        _scope: &mut v8::PinScope<'_, '_>,
        args: v8::FunctionCallbackArguments<'_>,
        _rv: v8::ReturnValue<'_, v8::Value>,
    ) {
        let pointer = v8::Local::<v8::External>::try_from(args.data())
            .unwrap()
            .value()
            .cast::<crate::native_bridge::PageScriptHost>();
        unsafe { &*pointer }.advance_svg_clocks_for_test(std::time::Duration::from_secs(4_000));
    }

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-crossed-boundaries.test/");
    let context = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context, |scope, host_ptr| {
        let data = v8::External::new(scope, host_ptr.cast());
        let callback = v8::Function::builder(advance_clock)
            .data(data.into())
            .build(scope)
            .unwrap();
        let global = scope.get_current_context().global(scope);
        assert_eq!(
            global.create_data_property(
                scope,
                crate::util::v8str(scope, "advanceSvgClock").into(),
                callback.into()
            ),
            Some(true)
        );
        Ok(())
    })
    .unwrap();
    vm.eval(r#"document.body.innerHTML='<svg><set id="animation" begin="0s" dur="1000s" repeatCount="3"/></svg>'; globalThis.events=[];
        animation.onbegin=()=>{events.push('begin'); advanceSvgClock();};
        animation.onrepeat=event=>events.push(event.detail); animation.onend=()=>events.push('end');"#).unwrap();
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "begin");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "begin|1|2|end");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_animation_removal_ends_the_interval_without_losing_queued_events() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-reinsert-events.test/");
    vm.eval(r#"document.body.innerHTML='<svg><set id="animation" begin="5s" dur="10s"/></svg>'; globalThis.svg=document.querySelector('svg'); globalThis.animation=document.querySelector('set'); globalThis.events=[];
        for(const type of ['beginEvent','repeatEvent','endEvent']) animation.addEventListener(type,event=>events.push(event.type));"#).unwrap();
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.eval("svg.pauseAnimations();svg.setCurrentTime(6);animation.remove()")
        .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "beginEvent|endEvent");
    vm.eval("svg.append(animation)").unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "beginEvent|endEvent|beginEvent"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn child_svg_repeat_events_reach_the_owning_windows_capture_listener() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-child-repeat-events.test/");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    vm.eval("document.body.innerHTML='<iframe></iframe>'")
        .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    vm.eval(r#"globalThis.events=[]; globalThis.other=document.querySelector('iframe').contentWindow;
        other.addEventListener('repeatEvent',other.Function('event', 'parent.events.push([event.detail,event.view===window,event instanceof TimeEvent].join(":"))'),true);
        other.document.body.innerHTML='<svg><set id="animation" begin="0s" dur="0.02s" repeatCount="2"/></svg>';"#).unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "1:true:true");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 32)]
async fn svg_timing_event_watchdog_bounds_listeners_and_their_microtasks() {
    use crate::v8_execution_watchdog::{V8ExecutionWatchdog, V8ExecutionWatchdogKind};
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for runaway in ["while(true) {}", "queueMicrotask(()=>{while(true) {}})"] {
        let mut vm = new_storage_page_task_executor_test_vm("https://svg-event-watchdog.test/");
        vm.eval(&format!(r#"document.body.innerHTML='<svg><set id="animation" begin="0s" dur="0.01s"/></svg>';globalThis.calls=0;animation.onbegin=()=>{{calls++;{runaway}}};"#)).unwrap();
        vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
            .unwrap();
        let _budget = V8ExecutionWatchdog::override_timeout_for_test(
            V8ExecutionWatchdogKind::SvgAnimationEvents,
            std::time::Duration::from_millis(100),
        );
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap();
        assert_eq!(
            vm.eval("[calls,6*7].join('|')").unwrap(),
            "1|42",
            "{runaway}"
        );
    }
}
