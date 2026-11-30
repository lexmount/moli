use super::*;

#[test]
fn keyframe_effect_copy_constructor_keeps_the_native_target_and_timing() {
    let mut vm = new_parsed_test_vm("https://effect-copy.test/", "<!doctype html><body></body>");
    let result = vm.eval(r#"
(() => {
    const target = document.createElement('div');
    document.body.appendChild(target);
    const original = new KeyframeEffect(target, [{opacity: 0.1}], {iterations: Infinity, duration: 1000});
    const copy = new KeyframeEffect(original);
    const animation = new Animation(copy);
    animation.play();
    let infinite = false;
    try { animation.finish(); } catch (error) { infinite = error.name === 'InvalidStateError'; }
    return copy !== original && animation.effect === copy && target.getAnimations().includes(animation) && infinite;
})()
"#).expect("KeyframeEffect copy should register with the original target");
    assert_eq!(result, "true");
}

#[test]
fn animation_accessors_reject_incompatible_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://animation-receiver.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(
            r#"
            const rejects = call => {
                try { call(); } catch (error) { return error instanceof TypeError; }
                return false;
            };
            const members = ['playState', 'pending', 'ready', 'finished', 'effect', 'timeline'];
            members.every(name => {
                const {get, set} = Object.getOwnPropertyDescriptor(Animation.prototype, name);
                return rejects(() => get.call({})) && (!set || rejects(() => set.call({}, null)));
            });
            "#,
        )
        .unwrap(),
        "true",
    );
}

#[test]
fn computed_style_samples_script_animations_in_the_animation_cascade() {
    let mut vm = new_parsed_test_vm(
        "https://script-animation-style.test/",
        "<!doctype html><div id=target style='opacity: .25'></div><div id=other style='opacity: .25'></div>",
    );
    let result = vm.eval(r#"
        const target = document.getElementById('target');
        const other = document.getElementById('other');
        const liveStyle = getComputedStyle(target);
        const paint = { opacity: [.25, .75], color: ['rgb(10, 20, 30)', 'rgb(10, 20, 30)'] };
        const animation = target.animate(paint, {duration: 1000, fill: 'forwards'});
        animation.currentTime = 500;
        const result = [liveStyle.opacity, liveStyle.getPropertyValue('color'), target.style.opacity];

        const extra = target.animate({opacity: [.25, .25]}, {duration: 1000, composite: 'add'});
        extra.currentTime = 500;
        result.push(liveStyle.opacity);
        extra.effect.target = other;
        result.push(liveStyle.opacity, getComputedStyle(other).opacity);
        extra.cancel();
        result.push(getComputedStyle(other).opacity);

        target.style.setProperty('opacity', '.875', 'important');
        result.push(liveStyle.opacity);
        target.style.setProperty('opacity', '.25');
        animation.finish();
        result.push(liveStyle.opacity);
        animation.cancel();
        result.push(liveStyle.opacity);
        JSON.stringify(result);
    "#).unwrap();
    assert_eq!(
        result,
        r#"["0.5","rgb(10, 20, 30)","0.25","0.75","0.5","0.5","0.25","0.875","0.75","0.25"]"#,
    );
}

#[test]
fn element_animate_uses_the_inert_owner_documents_timeline() {
    let mut vm = new_parsed_test_vm(
        "https://animation-detached-timeline.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(
            r#"
            const inert = new DOMParser().parseFromString('<div></div>', 'text/html');
            const target = inert.querySelector('div');
            const animation = target.animate(null);
            JSON.stringify([
                target.ownerDocument === inert,
                inert.defaultView === null,
                animation.timeline === inert.timeline,
                animation.timeline instanceof DocumentTimeline,
                animation.timeline.currentTime,
            ]);
            "#,
        )
        .unwrap(),
        "[true,true,true,true,null]",
    );
}

#[tokio::test(flavor = "current_thread")]
async fn finished_keyframe_changes_schedule_replacement_without_an_animation_frame_callback() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-replacement.test/",
        "<!doctype html><div id=target></div>",
        &loader,
    );
    vm.eval(
        r#"
        const target = document.getElementById('target');
        const timing = {duration: 100, fill: 'forwards'};
        const original = target.animate({opacity: .25}, timing);
        const newer = target.animate({color: 'red'}, timing);
        const events = [];
        original.onremove = event => events.push([original.replaceState, event.currentTime]);
        original.finish();
        newer.finish();
        "#,
    )
    .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
            newer.effect.setKeyframes({opacity: .5});
            JSON.stringify([original.replaceState, target.getAnimations().length, events]);
            "#,
        )
        .unwrap(),
        r#"["active",2,[]]"#,
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
            const afterRemoval = [original.replaceState, target.getAnimations()[0] === newer, events];
            original.persist();
            newer.cancel();
            JSON.stringify([...afterRemoval, original.replaceState, getComputedStyle(target).opacity]);
            "#,
        )
        .unwrap(),
        r#"["removed",true,[["removed",100]],"persisted","0.25"]"#,
    );
}

#[tokio::test(flavor = "current_thread")]
async fn animation_tasks_wait_for_their_effect_target_document() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-pending-document.test/",
        "<!doctype html><body></body>",
        &loader,
    );
    assert_eq!(
        vm.eval(
            r#"
            const inert = new DOMParser().parseFromString('<div></div><div></div><div></div>', 'text/html');
            const [played, paused, retargeted] = inert.querySelectorAll('div');
            const play = played.animate(null);
            play.timeline = document.timeline;
            const pause = new Animation(new KeyframeEffect(paused, null));
            pause.pause();
            const retarget = retargeted.animate(null, {timeline: document.timeline});
            const ready = [];
            play.ready.then(() => ready.push('play'));
            pause.ready.then(() => ready.push('pause'));
            retarget.ready.then(() => ready.push('retarget'));
            let frames = 0;
            requestAnimationFrame(() => {
                frames++;
                requestAnimationFrame(() => frames++);
            });
            JSON.stringify([play.pending, pause.pending, retarget.pending]);
            "#,
        )
        .unwrap(),
        "[true,true,true]",
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([frames, play.playState, play.pending, pause.pending, retarget.pending, ready])")
            .unwrap(),
        r#"[2,"finished",true,true,true,[]]"#,
    );

    vm.eval(
        r#"
        document.body.appendChild(played);
        document.adoptNode(paused);
        const replacement = inert.createElement('span');
        retarget.effect.target = replacement;
        document.body.appendChild(replacement);
        "#,
    )
    .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([play.pending, pause.pending, retarget.pending, ready.sort()])")
            .unwrap(),
        r#"[false,false,false,["pause","play","retarget"]]"#,
    );
}

#[tokio::test(flavor = "current_thread")]
async fn element_animation_dispatches_finish_to_event_target_listeners() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-finish-event.test/",
        "<!doctype html><body><div></div>",
        &loader,
    );
    vm.eval(
        r#"
        const animation = document.querySelector("div").animate([{opacity: 0}, {opacity: 1}], 125);
        const events = [];
        animation.addEventListener("finish", function (event) {
          events.push([
            this === animation,
            event.target === animation,
            event.isTrusted,
            event instanceof AnimationPlaybackEvent,
            event.currentTime,
            Number.isFinite(event.timelineTime) && event.timelineTime >= 0,
          ]);
        }, {once: true});
        animation.onfinish = event => events.push([event.type, animation.playState]);
        animation.finished.then(() => {
          events.push("promise");
          animation.addEventListener("finish", () => events.push("late listener"), {once: true});
        });
        "#,
    )
    .expect("Element.animate() should expose the EventTarget methods");
    assert_eq!(
        vm.eval("JSON.stringify([animation.pending, animation.playState, animation.currentTime, events])")
            .unwrap(),
        r#"[true,"running",0,[]]"#,
    );
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("rendering frames should advance the animation to its end");
    assert_eq!(
        vm.eval("JSON.stringify([animation instanceof EventTarget, animation.timeline === document.timeline, events])")
            .unwrap(),
        r#"[true,true,["promise",[true,true,true,true,125,true],["finish","finished"],"late listener"]]"#,
    );
}

#[tokio::test(flavor = "current_thread")]
async fn animation_playback_event_snapshots_effect_end_and_unresolved_timeline() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-finish-time.test/",
        "<!doctype html><body><div></div>",
        &loader,
    );
    assert_eq!(
        vm.eval(
            r#"
            const effect = new KeyframeEffect(document.querySelector("div"), [], {
              delay: 25, duration: 40, endDelay: -5, iterations: 2,
            });
            const animation = new Animation(effect, null);
            let finished;
            animation.onfinish = event => finished = event;
            animation.finish();
            animation.effect = null;
            typeof finished;
            "#,
        )
        .unwrap(),
        "undefined",
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::AnimationPlaybackEvent,
            &loader,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        vm.eval(
            r#"
            const time = new CSSUnitValue(6, "ms");
            const synthetic = new AnimationPlaybackEvent("finish", {currentTime: time});
            JSON.stringify([
              finished.currentTime, finished.timelineTime,
              finished.bubbles, finished.cancelable,
              synthetic.currentTime === time, synthetic.timelineTime, synthetic.isTrusted,
            ]);
            "#,
        )
        .unwrap(),
        "[100,null,false,false,true,null,false]",
    );
}

#[test]
fn animation_time_properties_convert_native_css_numbers() {
    let mut vm = new_parsed_test_vm(
        "https://animation-typed-time.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(
            r#"
            const animation = new Animation(new KeyframeEffect(null, [], 10000), null);
            const time = new CSSMathSum(CSS.s(2), CSS.ms(500));
            time.to = () => { throw new Error("conversion must use the native value"); };
            animation.currentTime = time;
            const current = animation.currentTime;
            animation.startTime = CSSNumericValue.parse("3000");
            let invalidUnit = false;
            try { animation.startTime = CSS.percent(10); }
            catch (error) { invalidUnit = error instanceof TypeError; }
            JSON.stringify([current, animation.startTime, animation.currentTime, invalidUnit]);
            "#,
        )
        .unwrap(),
        "[2500,3000,null,true]",
    );
}

#[test]
fn element_animate_converts_options_before_reading_keyframes() {
    let mut vm = new_parsed_test_vm(
        "https://animation-options.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(
            r#"
            const reads = [];
            const options = Object.create({
              get duration() { reads.push("duration"); return 300; },
              get composite() { reads.push("composite"); return "add"; },
              get id() {
                reads.push("id");
                return { toString() {
                  reads.push("id string");
                  return String.fromCharCode(0xd800);
                } };
              },
              get timeline() { reads.push("timeline"); return null; }
            });
            const frames = [{ get opacity() { reads.push("keyframe"); return "1"; } }];
            const animation = document.body.animate(frames, options);
            const id = animation.id.charCodeAt(0);
            animation.id = String.fromCharCode(0xdc00);
            let invalidTimeline = false;
            try { document.body.animate(frames, { timeline: {} }); }
            catch (error) { invalidTimeline = error instanceof TypeError; }
            JSON.stringify([reads, id, animation.id.charCodeAt(0),
                animation.timeline, animation.effect.composite, invalidTimeline]);
            "#,
        )
        .unwrap(),
        r#"[["duration","composite","id","id string","timeline","keyframe"],55296,56320,null,"add",true]"#,
    );
}

#[test]
fn script_keyframe_updates_replace_the_snapshot_only_after_success() {
    let mut vm = new_parsed_test_vm(
        "https://animation-keyframes.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(
            r#"
            const input = { left: ['10px', '20px'], offset: [0, 1] };
            const effect = new KeyframeEffect(null, input);
            const copy = new KeyframeEffect(effect);
            input.left[0] = '40px';
            effect.getKeyframes()[0].left = '30px';
            let rejected = false;
            try { effect.setKeyframes([{ left: '50px', offset: 2 }]); }
            catch (error) { rejected = error instanceof TypeError; }
            const before = effect.getKeyframes().map(frame => frame.left);
            effect.setKeyframes([{ left: '60px' }]);
            JSON.stringify([rejected, before, effect.getKeyframes()[0].left,
                copy.getKeyframes()[0].left]);
            "#,
        )
        .unwrap(),
        r#"[true,["10px","20px"],"60px","10px"]"#,
    );
}

#[test]
fn invalid_animation_inputs_leave_existing_effect_state_intact() {
    let mut vm = new_parsed_test_vm(
        "https://animation-inputs.test/",
        "<!doctype html><body></body>",
    );
    assert_eq!(
        vm.eval(
            r#"
            const effect = new KeyframeEffect(document.body, null);
            const animation = new Animation(effect);
            let readOptions = false;
            const rejected = [
              () => new Animation(effect, {}),
              () => { animation.timeline = {}; },
              () => new KeyframeEffect({}, null),
              () => new KeyframeEffect(null),
              () => new KeyframeEffect(null, 1, { get duration() { readOptions = true; } }),
            ].map(action => {
              try { action(); } catch (error) { return error instanceof TypeError; }
              return false;
            });
            JSON.stringify([rejected, animation.effect === effect,
                animation.timeline === document.timeline, readOptions]);
            "#,
        )
        .unwrap(),
        "[[true,true,true,true,true],true,true,false]",
    );
}

#[test]
fn reassigning_a_keyframe_effect_target_moves_the_running_animation() {
    let mut vm = new_parsed_test_vm(
        "https://animation-effect-target.test/",
        "<!doctype html><body><div id=\"first\"></div><div id=\"second\"></div>",
    );
    assert_eq!(
        vm.eval(
            r#"
            const first = document.getElementById("first");
            const second = document.getElementById("second");
            const animation = first.animate([], 1000);
            const effect = animation.effect;
            const copy = new KeyframeEffect(effect);
            const initial = effect.target === first && copy.target === first;
            effect.target = second;
            let invalid;
            try { effect.target = {}; } catch (error) { invalid = error instanceof TypeError; }
            const moved = first.getAnimations().length === 0 &&
              second.getAnimations()[0] === animation && effect.target === second;
            effect.target = null;
            JSON.stringify([
              initial, moved, invalid, effect.target, second.getAnimations().length, copy.target === first
            ]);
            "#,
        )
        .unwrap(),
        "[true,true,true,null,0,true]",
    );
}

#[tokio::test(flavor = "current_thread")]
async fn finishing_an_already_finished_animation_preserves_its_start_time() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-finish-start-time.test/",
        "<!doctype html><body><div></div>",
        &loader,
    );
    vm.eval(
        r#"
        const animation = document.querySelector('div').animate(null, 1000);
        animation.finish();
        const start = animation.startTime;
        const firstSample = document.timeline.currentTime;
        let laterSample = null;
        requestAnimationFrame(() => { laterSample = document.timeline.currentTime; });
        "#,
    )
    .unwrap();
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
            animation.finish();
            JSON.stringify([laterSample > firstSample, animation.startTime === start, animation.currentTime]);
            "#,
        )
        .unwrap(),
        "[true,true,1000]",
    );
}

#[test]
fn element_get_animations_tracks_script_created_animations() {
    let mut vm = new_parsed_test_vm(
        "https://animation-registry.test/",
        "<!doctype html><body><div id=\"first\"></div><div id=\"second\"></div></body>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const first = document.getElementById("first");
              const second = document.getElementById("second");
              const animation = first.animate(
                [{ opacity: 1 }, { opacity: 0 }],
                1000
              );

              const initial = first.getAnimations();
              const secondInitial = second.getAnimations();
              animation.pause();
              const paused = first.getAnimations();
              animation.cancel();
              const cancelled = first.getAnimations();
              animation.play();
              const replayed = first.getAnimations();
              animation.finish();
              const finished = first.getAnimations();

              const manual = new Animation(
                new KeyframeEffect(first, [{ opacity: 0 }], 1000),
                document.timeline
              );
              manual.play();
              const manuallyPlayed = first.getAnimations();

              return JSON.stringify({
                initial: [initial.length, initial[0] === animation],
                secondInitial: secondInitial.length,
                paused: [paused.length, paused[0] === animation],
                cancelled: cancelled.length,
                replayed: [replayed.length, replayed[0] === animation],
                finished: finished.length,
                manuallyPlayed: [
                  manuallyPlayed.length,
                  manuallyPlayed[0] === manual
                ]
              });
            })()
            "#,
        )
        .expect("Element.getAnimations registry probe should evaluate");

    assert_eq!(
        result,
        r#"{"initial":[1,true],"secondInitial":0,"paused":[1,true],"cancelled":0,"replayed":[1,true],"finished":0,"manuallyPlayed":[1,true]}"#
    );
}

#[test]
fn animation_effect_setter_validates_before_changing_the_active_animation() {
    let mut vm = new_parsed_test_vm(
        "https://animation-effect-assignment.test/",
        "<!doctype html><body><div></div>",
    );
    assert_eq!(
        vm.eval(
            r#"
            const target = document.querySelector('div');
            const effect = new KeyframeEffect(target, [], 10_000);
            const animation = new Animation(effect);
            animation.play();
            let rejected = false;
            try {
                animation.effect = {};
            } catch (error) {
                rejected = error instanceof TypeError;
            }
            const retained = animation.effect === effect && target.getAnimations()[0] === animation;
            animation.effect = null;
            JSON.stringify([
                rejected, retained, animation.effect === null, target.getAnimations().length === 0,
            ]);
            "#,
        )
        .unwrap(),
        "[true,true,true,true]",
    );
}

#[tokio::test(flavor = "current_thread")]
async fn animation_internal_callback_state_ignores_public_spoofing() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animations-callback-slots.test/page.html",
        "<!doctype html><body></body>",
        &loader,
    );

    let initial = vm
        .eval(
            r#"
            (() => {
              globalThis.__animationCallbackEvents = [];
              Object.defineProperties(Object.prototype, {
                __moliAnimationPromiseResolve: {
                  configurable: true,
                  value: () => globalThis.__animationCallbackEvents.push("prototype-resolve")
                },
                __moliAnimationMicrotaskAnimation: {
                  configurable: true,
                  value: null
                },
                __moliAnimationMicrotaskToken: {
                  configurable: true,
                  value: -1
                }
              });
              const target = document.body.appendChild(document.createElement("div"));
              const animation = target.animate(
                { backgroundImage: ["url(real.png)", "url(real.png)"] },
                { duration: 1 }
              );
              const ownNames = Object.getOwnPropertyNames(animation)
                .filter(name => name.startsWith("__moliAnimation"))
                .sort();
              Object.defineProperties(animation, {
                __moliAnimationPromiseResolve: {
                  configurable: true,
                  value: () => globalThis.__animationCallbackEvents.push("own-resolve")
                },
                __moliAnimationMicrotaskAnimation: {
                  configurable: true,
                  value: null
                },
                __moliAnimationMicrotaskToken: {
                  configurable: true,
                  value: -1
                }
              });
              animation.finished.then(
                () => {
                  globalThis.__animationCallbackEvents.push(
                    `finished:${animation.playState}:${getComputedStyle(target).backgroundImage}`
                  );
                },
                error => {
                  globalThis.__animationCallbackEvents.push(`rejected:${error && error.name}`);
                }
              );
              return JSON.stringify({ ownNames, events: globalThis.__animationCallbackEvents });
            })()
            "#,
        )
        .expect("Animation internal callback spoofing setup should evaluate");
    assert_eq!(initial, r#"{"ownNames":[],"events":[]}"#);

    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .expect("rendering frames should settle the animation promise");
    let settled = vm
        .eval("JSON.stringify(globalThis.__animationCallbackEvents)")
        .expect("Animation internal callback promise should settle");
    assert_eq!(
        settled,
        r#"["finished:finished:url(\"https://animations-callback-slots.test/real.png\")"]"#
    );
}
#[test]
fn animation_declared_prototype_methods_preserve_descriptors_and_behavior() {
    let mut vm = new_parsed_test_vm(
        "https://animations-declared-methods.test/",
        "<!doctype html><body><div id=\"target\"></div></body>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const target = document.getElementById("target");
              const descriptors = [
                [Element.prototype, "animate", 1],
                [Element.prototype, "getAnimations", 0],
                [KeyframeEffect.prototype, "setKeyframes", 1],
                [Animation.prototype, "play", 0],
                [Animation.prototype, "pause", 0],
                [Animation.prototype, "cancel", 0],
                [Animation.prototype, "finish", 0],
                [Animation.prototype, "reverse", 0],
                [Animation.prototype, "commitStyles", 0],
              ].map(([prototype, name, expectedLength]) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                return [
                  name,
                  typeof descriptor?.value,
                  descriptor?.value?.name,
                  descriptor?.value?.length,
                  expectedLength,
                  descriptor?.enumerable,
                  descriptor?.writable,
                  descriptor?.configurable
                ].join(":");
              });
              const effect = new KeyframeEffect(target, [{ opacity: 0 }], 1000);
              const setKeyframesResult = effect.setKeyframes([{ opacity: 1 }]) === undefined;
              const animation = target.animate({ opacity: [0, 1] }, { duration: 1 });
              const animations = target.getAnimations();
              return JSON.stringify({
                descriptors,
                setKeyframesResult,
                animationInstance: animation instanceof Animation,
                animationState: animation.playState,
                animationsIsArray: Array.isArray(animations),
              });
            })()
            "#,
        )
        .expect("Animation declared prototype method probe should evaluate");

    assert_eq!(
        result,
        r#"{"descriptors":["animate:function:animate:1:1:true:true:true","getAnimations:function:getAnimations:0:0:true:true:true","setKeyframes:function:setKeyframes:1:1:true:true:true","play:function:play:0:0:true:true:true","pause:function:pause:0:0:true:true:true","cancel:function:cancel:0:0:true:true:true","finish:function:finish:0:0:true:true:true","reverse:function:reverse:0:0:true:true:true","commitStyles:function:commitStyles:0:0:true:true:true"],"setKeyframesResult":true,"animationInstance":true,"animationState":"running","animationsIsArray":true}"#
    );
}
#[test]
fn keyframe_effect_applies_background_image_against_document_base_url() {
    let mut vm = new_parsed_test_vm(
        "https://animations.test/page.html",
        r#"<!doctype html><base href="/non-existent-base/"><body><div id="target"></div></body>"#,
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const target = document.getElementById("target");
              const keyframe = new KeyframeEffect(target, [
                { backgroundImage: "url(something.png)" },
                { backgroundImage: "url(something.png)" }
              ], 10000);
              const animation = new Animation(keyframe, document.timeline);
              animation.play();
              const running = getComputedStyle(target).backgroundImage;
              animation.cancel();
              const canceled = getComputedStyle(target).backgroundImage;
              return `${running}|${canceled}`;
            })()
            "#,
        )
        .expect("KeyframeEffect background image probe should evaluate");

    assert_eq!(
        result,
        r#"url("https://animations.test/non-existent-base/something.png")|none"#
    );
}
#[tokio::test(flavor = "current_thread")]
async fn animation_private_slots_ignore_reflection_and_spoofing() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animations-declared-slots.test/page.html",
        "<!doctype html><body><div id=\"target\"></div></body>",
        &loader,
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const target = document.getElementById("target");
              const realEffect = new KeyframeEffect(target, [
                { backgroundImage: "url(real.png)" }
              ], 1000);
              const animation = new Animation(realEffect, document.timeline);
              let onfinishCount = 0;
              animation.onfinish = () => {
                onfinishCount += 1;
              };
              globalThis.readFinishCount = () => onfinishCount;
              const animationOwnSlots = Object.getOwnPropertyNames(animation)
                .filter(name => name.startsWith("__moliAnimation"))
                .sort();
              const keyframeOwnSlots = Object.getOwnPropertyNames(realEffect)
                .filter(name => name.startsWith("__moliKeyframeEffect"))
                .sort();

              const protoEffect = new KeyframeEffect(target, [
                { backgroundImage: "url(proto.png)" }
              ], 1000);
              Animation.prototype.__moliAnimationPlayState = "running";
              Animation.prototype.__moliAnimationEffect = protoEffect;
              Animation.prototype.__moliAnimationTimeline = document.timeline;
              Animation.prototype.__moliAnimationStartTime = 12;
              Animation.prototype.__moliAnimationOnfinish = () => {
                throw new Error("prototype onfinish");
              };
              Animation.prototype.__moliAnimationFinishedResolve = () => {
                throw new Error("prototype resolve");
              };
              Animation.prototype.__moliAnimationFinishToken = 99;
              KeyframeEffect.prototype.__moliKeyframeEffectTarget = target;
              KeyframeEffect.prototype.__moliKeyframeEffectKeyframes = [
                { backgroundImage: "url(proto-keyframe.png)" }
              ];
              Object.defineProperties(animation, {
                __moliAnimationEffect: { value: protoEffect, configurable: true },
                __moliAnimationPlayState: { value: "paused", configurable: true },
                __moliAnimationOnfinish: {
                  value: () => { throw new Error("own onfinish"); },
                  configurable: true
                },
                __moliAnimationFinishedResolve: {
                  value: () => { throw new Error("own resolve"); },
                  configurable: true
                }
              });
              Object.defineProperty(realEffect, "__moliKeyframeEffectKeyframes", {
                value: [{ backgroundImage: "url(raw-own.png)" }],
                configurable: true
              });
              const pollutedAnimationOwnSlots = Object.getOwnPropertyNames(animation)
                .filter(name => name.startsWith("__moliAnimation"))
                .sort();
              const pollutedKeyframeOwnSlots = Object.getOwnPropertyNames(realEffect)
                .filter(name => name.startsWith("__moliKeyframeEffect"))
                .sort();

              animation.play();
              const realAfterPlay = getComputedStyle(target).backgroundImage;
              const realStateAfterPlay = animation.playState;
              let realFinish;
              try {
                animation.finish();
                realFinish = "ok";
              } catch (error) {
                realFinish = `throw:${error && error.message}`;
              }
              const realStateAfterFinish = animation.playState;
              const realOnfinishCount = onfinishCount;
              realEffect.setKeyframes([
                { backgroundImage: "url(updated.png)" }
              ]);
              animation.cancel();
              const realAfterCancel = getComputedStyle(target).backgroundImage;
              animation.play();
              const realAfterSetKeyframes = getComputedStyle(target).backgroundImage;
              animation.pause();
              target.style.backgroundImage = "";

              const fakeAnimation = Object.create(Animation.prototype);
              const fakeEffect = Object.create(KeyframeEffect.prototype);
              KeyframeEffect.prototype.setKeyframes.call(fakeEffect, [
                { backgroundImage: "url(fake-own.png)" }
              ]);
              const fakeEffectOwnSlots = Object.getOwnPropertyNames(fakeEffect)
                .filter(name => name.startsWith("__moliKeyframeEffect"))
                .sort();

              const before = target.style.backgroundImage || "";
              Animation.prototype.play.call(fakeAnimation);
              const afterPlay = target.style.backgroundImage || "";
              const fakeAnimationOwnSlotsAfterPlay = Object.getOwnPropertyNames(fakeAnimation)
                .filter(name => name.startsWith("__moliAnimation"))
                .sort();
              let finish;
              try {
                Animation.prototype.finish.call(fakeAnimation);
                finish = "ok";
              } catch (error) {
                finish = `throw:${error && error.message}`;
              }
              const afterFinish = target.style.backgroundImage || "";

              return JSON.stringify({
                animationOwnSlots,
                keyframeOwnSlots,
                pollutedAnimationOwnSlots,
                pollutedKeyframeOwnSlots,
                fakeEffectOwnSlots,
                fakeAnimationOwnSlotsAfterPlay,
                finish,
                real: [
                  realStateAfterPlay,
                  realAfterPlay,
                  realFinish,
                  realStateAfterFinish,
                  realOnfinishCount,
                  realAfterCancel,
                  realAfterSetKeyframes
                ].join("|"),
                fake: [
                  before,
                  afterPlay,
                  afterFinish
                ].join("|")
              });
            })()
            "#,
        )
        .expect("Animation declared-slot probe should evaluate");

    assert_eq!(
        result,
        r#"{"animationOwnSlots":[],"keyframeOwnSlots":[],"pollutedAnimationOwnSlots":["__moliAnimationEffect","__moliAnimationFinishedResolve","__moliAnimationOnfinish","__moliAnimationPlayState"],"pollutedKeyframeOwnSlots":["__moliKeyframeEffectKeyframes"],"fakeEffectOwnSlots":[],"fakeAnimationOwnSlotsAfterPlay":[],"finish":"ok","real":"running|url(\"https://animations-declared-slots.test/real.png\")|ok|finished|0|none|url(\"https://animations-declared-slots.test/updated.png\")","fake":"||"}"#
    );
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 8)
        .await
        .unwrap();
    assert_eq!(vm.eval("String(readFinishCount())").unwrap(), "1");
}

#[test]
fn css_animation_interfaces_have_realm_local_constructors_and_exposure() {
    for url in [
        "https://interface-exposure.test/",
        "http://interface-exposure.test/",
    ] {
        let mut vm = new_storage_test_vm(url);
        assert_eq!(vm.eval(r#"
(() => {
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const names = ["CSSAnimation", "CSSTransition"];
  const parents = {"CSSAnimation": "Animation", "CSSTransition": "Animation"};
  if (!document.documentElement) document.appendChild(document.createElement('html'));
  if (!document.body) document.documentElement.appendChild(document.createElement('body'));
  const child = document.createElement('iframe');
  document.body.appendChild(child);
  const other = child.contentWindow;
  for (const realm of [window, other]) {
    for (const name of names) {
      const C = realm[name];
      assert(typeof C === 'function' && C.name === name && C.length === 0, name + ' constructor');
      assert(C.prototype.constructor === C, name + ' prototype identity');
      assert(Object.getPrototypeOf(C.prototype) === (parents[name] ? realm[parents[name]].prototype : realm.Object.prototype), name + ' prototype inheritance');
      assert(realm[name] === C, name + ' stable lazy materialization');
      for (const invoke of [() => C(), () => new C(), () => Reflect.construct(C, [], function Subclass() {})]) {
        let error;
        try { invoke(); } catch (caught) { error = caught; }
        assert(error instanceof realm.TypeError, name + ' rejects construction in callee realm');
      }
      assert(C !== (realm === window ? other[name] : window[name]), name + ' distinct realm constructors');
    }
  }
  return 'passed';
})()
"#).unwrap(), "passed", "{url}");
    }
}
