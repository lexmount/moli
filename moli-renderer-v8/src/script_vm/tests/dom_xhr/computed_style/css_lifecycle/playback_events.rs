use super::playback_contracts::assert_async_sample;
use super::*;

#[tokio::test]
async fn document_open_keeps_queued_animation_playback_snapshots() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-events.test/document-open",
        r#"<!doctype html><style>
            @keyframes fade { from { opacity: 0 } to { opacity: 1 } }
        </style><div id="box"></div>"#,
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(
        r#"
        window.finishTimes = [];
        window.cssFinishTimes = [];
        window.motion = new Animation(new KeyframeEffect(null, [], 1000));
        motion.onfinish = event => finishTimes.push(event.currentTime);
        motion.finish();

        box.style.animation = 'fade 1s linear both paused';
        window.cssMotion = box.getAnimations()[0];
        cssMotion.effect.target = null;
        cssMotion.onfinish = event => cssFinishTimes.push([
            event.currentTime, event.target === cssMotion, event.isTrusted
        ]);
        cssMotion.finish();

        document.open();
        document.write('<!doctype html><body>new</body>');
        document.close();
        motion.currentTime = 1700;
        "#,
    )
    .unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "JSON.stringify([finishTimes, cssFinishTimes])",
        "[[1000],[[1000,true,true]]]",
    )
    .await;
    assert_eq!(vm.eval("motion.currentTime").unwrap(), "1700");
}

#[tokio::test]
async fn opening_the_document_during_playback_dispatch_keeps_the_rest_of_the_batch() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-events.test/document-open-during-dispatch",
        "<!doctype html><body>old</body>",
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(
        r#"
        window.finishTimes = [];
        window.first = new Animation(new KeyframeEffect(null, [], 1000));
        window.second = new Animation(new KeyframeEffect(null, [], 2000));
        first.onfinish = event => {
            finishTimes.push(event.currentTime);
            document.open();
            document.write('<!doctype html><body>new</body>');
            document.close();
        };
        second.onfinish = event => finishTimes.push(event.currentTime);
        first.finish();
        second.finish();
        "#,
    )
    .unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "JSON.stringify(finishTimes)",
        "[1000,2000]",
    )
    .await;
}

#[tokio::test]
async fn css_cancellation_rejects_the_old_promise_at_the_style_observation() {
    assert_async_sample(
        r#"<!doctype html><style>
            @keyframes hold { from{opacity:0} to{opacity:1} }
            #box { animation:hold 60s both paused }
        </style><div id=box></div>"#,
        r#"
        globalThis.result = null;
        (async () => {
            const animation = box.getAnimations()[0];
            const old = animation.finished;
            let rejection = null;
            let events = 0;
            old.catch(error => { rejection = error.name; });
            animation.oncancel = () => { events++; };
            box.style.animation = 'none';
            const remaining = box.getAnimations().length;
            const updated = animation.finished;
            await Promise.resolve();
            return [remaining, old !== updated, rejection, events, animation.finished === updated];
        })().then(value => result = JSON.stringify(value), error => result = String(error));
        "#,
        r#"[0,true,"AbortError",0,true]"#,
    )
    .await;
}

#[cfg(feature = "devtools")]
#[test]
fn animation_and_effect_wrappers_follow_the_observers_world() {
    let mut vm = new_parsed_test_vm(
        "https://animation-contract.test/worlds",
        "<!doctype html><div id=box></div><div id=next></div>",
    );
    vm.eval(
        r#"
        globalThis.mainAnimation = box.animate({opacity:[0,1]}, {duration:60000, fill:'both'});
        mainAnimation.marker = 123;
        mainAnimation.id = 'shared animation';
    "#,
    )
    .unwrap();
    let isolated = vm
        .create_isolated_world("animation-observer", false)
        .unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(
            isolated,
            r#"
            globalThis.observed = box.getAnimations()[0];
            const effect = observed.effect;
            observed.pause();
            observed.currentTime = 500;
            JSON.stringify([
                observed.marker === undefined, observed instanceof Animation,
                effect instanceof KeyframeEffect, effect.target === box,
                observed.timeline === document.timeline, observed === box.getAnimations()[0],
                effect === observed.effect,
                observed.id === 'shared animation',
            ])
        "#
        )
        .unwrap(),
        "[true,true,true,true,true,true,true,true]"
    );
    assert_eq!(vm.eval("JSON.stringify([mainAnimation.currentTime, mainAnimation.marker, mainAnimation.effect.target === box])").unwrap(), "[500,123,true]");
    vm.eval_in_isolated_context(
        isolated,
        r#"
        observed.effect.target = next;
        globalThis.finishedWithLocalWrapper = false;
        observed.finished.then(value => { finishedWithLocalWrapper = value === observed; });
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("String(mainAnimation.effect.target === next)")
            .unwrap(),
        "true"
    );
    vm.eval("mainAnimation.finish()").unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(isolated, "String(finishedWithLocalWrapper)")
            .unwrap(),
        "true"
    );
}

#[cfg(feature = "devtools")]
#[tokio::test]
async fn animation_event_target_shares_dispatch_order_and_cancellation_across_worlds() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-contract.test/world-events",
        "<!doctype html><div id=box data-trace=''></div>",
        &loader,
    );
    vm.eval(
        r#"
        globalThis.animation = box.animate({opacity:[0,1]}, {duration:60000, fill:'both'});
        animation.pause();
        for (const type of ['probe', 'finish', 'cancel']) {
            animation.addEventListener(type, function(event) {
                box.dataset.trace += type + ':first:' + (this === animation && event.target === animation) + '|';
            });
        }
        "#,
    ).unwrap();
    let isolated = vm
        .create_isolated_world("animation-event-observer", false)
        .unwrap();
    vm.eval_in_isolated_context(
        isolated,
        r#"
        globalThis.animation = box.getAnimations()[0];
        for (const type of ['probe', 'finish', 'cancel']) {
            animation.addEventListener(type, function(event) {
                const local = this === animation && event.target === animation
                    && event.currentTarget === animation && event.marker === undefined
                    && event instanceof (type === 'probe' ? Event : AnimationPlaybackEvent)
                    && event.isTrusted === (type !== 'probe');
                box.dataset.trace += type + ':isolated:' + local + '|';
                if (type === 'probe') event.preventDefault();
                if (type !== 'finish') event.stopImmediatePropagation();
            });
        }
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"
            for (const type of ['probe', 'finish', 'cancel'])
                animation.addEventListener(type, () => { box.dataset.trace += type + ':last|'; });
            (() => {
                const event = new Event('probe', {cancelable:true});
                event.marker = 42;
                return JSON.stringify([animation.dispatchEvent(event), event.defaultPrevented, box.dataset.trace]);
            })()
            "#,
        ).unwrap(),
        r#"[false,true,"probe:first:true|probe:isolated:true|"]"#,
    );
    vm.eval("box.dataset.trace = ''; animation.finish()")
        .unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "box.dataset.trace",
        "finish:first:true|finish:isolated:true|finish:last|",
    )
    .await;
    vm.eval("box.dataset.trace = ''; animation.cancel()")
        .unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "box.dataset.trace",
        "cancel:first:true|cancel:isolated:true|",
    )
    .await;

    let wrapper = vm
        .with_default_context_scope_and_checkpoint_for_test(|scope, _| {
            let global = scope.get_current_context().global(scope);
            let value = global
                .get(scope, crate::util::v8str(scope, "animation").into())
                .unwrap();
            Ok(v8::Weak::new(
                scope,
                v8::Local::<v8::Object>::try_from(value).unwrap(),
            ))
        })
        .unwrap();
    vm.eval("animation = null").unwrap();
    vm.eval_in_isolated_context(isolated, "animation = null")
        .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
        .await
        .unwrap();
    vm.renderer_document_isolate
        .with_entered_renderer_document_isolate(|isolate| {
            isolate.low_memory_notification();
            Ok(())
        })
        .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        assert!(
            wrapper.to_local(scope).is_none(),
            "the shared registry must be collectible"
        );
        Ok(())
    })
    .unwrap();
}

#[test]
fn css_animation_timeline_none_and_unresolved_progress_do_not_use_the_document_clock() {
    let mut vm = new_parsed_test_vm(
        "https://animation-contract.test/css-timeline",
        "<!doctype html><style>@keyframes fade { from { opacity: .2 } to { opacity: .8 } }</style><div id=probe></div>",
    );
    assert_eq!(
        vm.eval(
            r#"
        probe.style.animation = 'fade 10s linear both';
        const motion = probe.getAnimations()[0];
        const startsOnDocument = motion.timeline === document.timeline;
        probe.style.animationTimeline = 'none';
        const detached = motion.timeline === null && motion.currentTime === null;
        probe.style.animationTimeline = 'scroll()';
        const unresolved = motion.timeline === null && motion.currentTime === null;
        probe.style.animationTimeline = 'auto';
        const same = probe.getAnimations()[0] === motion && motion.timeline === document.timeline;
        motion.timeline = null;
        probe.style.animationTimeline = 'none';
        probe.style.animationTimeline = 'auto';
        JSON.stringify([startsOnDocument, detached, unresolved, same, motion.timeline === null]);
    "#
        )
        .unwrap(),
        "[true,true,true,true,true]"
    );
}

#[tokio::test]
async fn retained_css_animation_keeps_its_last_timeline_after_removal() {
    assert_async_sample(
        "<!doctype html><style>@keyframes fade{from{opacity:0}to{opacity:1}}</style><div id=probe></div>",
        r#"
        globalThis.result = null;
        (async () => {
            const frame = document.createElement('iframe');
            await new Promise(resolve => {
                frame.onload = resolve;
                frame.srcdoc = '<p>child</p>';
                document.body.append(frame);
            });
            const probe = document.getElementById('probe');
            const result = [];
            for (const [initial, next] of [['auto', 'none'], ['none', 'auto']]) {
                probe.style.animation = 'fade 100s linear both paused';
                probe.style.animationTimeline = initial;
                const a = probe.getAnimations()[0];
                probe.style.animationTimeline = next;
                void a.playState;
                const timeline = next === 'none' ? null : document.timeline;
                result.push(a.timeline === timeline);
                probe.style.animationName = 'none';
                result.push(a.playState === 'idle', a.timeline === timeline);
            }
            probe.style.animation = 'fade 100s linear both paused';
            const a = probe.getAnimations()[0];
            const explicit = frame.contentDocument.timeline;
            a.timeline = explicit;
            probe.style.animationTimeline = 'none';
            probe.style.animationName = 'none';
            result.push(a.playState === 'idle', a.timeline === explicit);
            return result;
        })().then(value => result = JSON.stringify(value), error => result = String(error));
        "#,
        "[true,true,true,true,true,true,true,true]",
    )
    .await;
}

#[tokio::test]
async fn css_animation_delivers_iteration_events_without_layout_queries() {
    assert_async_sample(
        "<!doctype html><style>@keyframes fade { from { opacity: .2 } to { opacity: .8 } }</style><div id=probe></div>",
        r#"
        globalThis.result = null;
        const trace = [];
        for (const type of ['animationstart', 'animationiteration', 'animationend']) {
          probe.addEventListener(type, ({elapsedTime}) => {
            trace.push([type, Math.round(elapsedTime * 1000)]);
            if (type === 'animationend') result = JSON.stringify(trace);
          });
        }
        probe.style.animation = 'fade 200ms linear 3';
        "#,
        r#"[["animationstart",0],["animationiteration",200],["animationiteration",400],["animationend",600]]"#,
    )
    .await;
}

#[tokio::test]
async fn element_animation_dispatches_finish_to_event_target_listeners() {
    assert_async_sample(
        "<!doctype html><div></div>",
        r#"
        globalThis.result = null;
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
        animation.onfinish = event => {
          events.push([event.type, animation.playState]);
          result = JSON.stringify([animation instanceof EventTarget, animation.timeline === document.timeline, events]);
        };
        "#,
        r#"[true,true,[[true,true,true,true,125,true],["finish","finished"]]]"#,
    )
    .await;
}

#[tokio::test]
async fn zero_duration_animation_resolves_ready_before_finished() {
    assert_async_sample(
        "<!doctype html><div id=box></div>",
        r#"
        globalThis.result = null;
        (async () => {
            const animation = box.animate({opacity: [0, 1]}, 0);
            const ready = animation.ready;
            const finished = animation.finished;
            const order = [];
            await Promise.all([
                ready.then(value => order.push(['ready', value === animation])),
                finished.then(value => order.push([
                    'finished', value === animation, animation.pending, animation.startTime !== null,
                ])),
            ]);
            return [order, animation.ready === ready, animation.finished === finished];
        })().then(value => result = JSON.stringify(value), error => result = String(error));
        "#,
        r#"[[["ready",true],["finished",true,false,true]],true,true]"#,
    )
    .await;
}

#[tokio::test]
async fn finishing_a_detached_pending_play_settles_finished_before_ready() {
    assert_async_sample(
        "<!doctype html><div id=box></div>",
        r#"
        globalThis.result = null;
        (async () => {
            const results = [];
            for (const operation of ['finish', 'seek', 'pause-finish']) {
                const animation = box.animate({opacity: [0, 1]}, 1000);
                animation.timeline = null;
                if (operation === 'pause-finish') animation.pause();
                const ready = animation.ready;
                const finished = animation.finished;
                let readyResolved = false;
                let finishedResolved = false;
                ready.then(() => { readyResolved = true; });
                finished.then(value => { finishedResolved = value === animation; });
                if (operation === 'seek') {
                    animation.currentTime = 1000;
                    await Promise.resolve();
                } else {
                    animation.finish();
                }
                await Promise.resolve();
                results.push([
                    readyResolved, finishedResolved,
                    animation.ready === ready, animation.finished === finished,
                    animation.pending, animation.playState, animation.currentTime,
                ]);
            }
            return results;
        })().then(value => result = JSON.stringify(value), error => result = String(error));
        "#,
        r#"[[false,true,true,true,true,"finished",1000],[false,true,true,true,true,"finished",1000],[false,false,true,true,true,"paused",1000]]"#,
    )
    .await;
}

#[tokio::test]
async fn finishing_without_a_timeline_holds_at_the_effect_end() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-contract.test/no-timeline",
        "<!doctype html><div></div>",
        &loader,
    );
    vm.eval(
        r#"
        const effect = new KeyframeEffect(document.querySelector("div"), [], {
          delay: 25, duration: 40, endDelay: -5, iterations: 2,
        });
        const animation = new Animation(effect, null);
        let finishCount = 0;
        animation.onfinish = () => ++finishCount;
        animation.finish();
        "#,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 8)
        .await
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
        const time = new CSSUnitValue(6, "ms");
        const synthetic = new AnimationPlaybackEvent("finish", {currentTime: time});
        JSON.stringify([
            animation.playState, animation.currentTime, animation.startTime, finishCount,
            synthetic.currentTime === time, synthetic.timelineTime, synthetic.isTrusted,
        ])
        "#
        )
        .unwrap(),
        r#"["paused",100,null,0,true,null,false]"#,
    );
}

#[test]
fn animation_playback_event_has_nullable_readonly_native_payload() {
    let mut vm = new_parsed_test_vm(
        "https://animation-contract.test/playback-event",
        "<!doctype html>",
    );
    assert_eq!(vm.eval(r#"JSON.stringify((()=>{
        const order=[];const e=new AnimationPlaybackEvent('finish',{
            get bubbles(){order.push('bubbles');return true},
            get cancelable(){order.push('cancelable');return false},
            get composed(){order.push('composed');return true},
            get currentTime(){order.push('currentTime');return 1000},
            get timelineTime(){order.push('timelineTime');return 5},
        });
        const empty=new AnimationPlaybackEvent('cancel');
        e.currentTime=7;
        const getter=Object.getOwnPropertyDescriptor(AnimationPlaybackEvent.prototype,'currentTime').get;
        let illegal=false,nonfinite=false;
        try{getter.call(new Event('finish'))}catch(e){illegal=e instanceof TypeError}
        try{new AnimationPlaybackEvent('finish',{currentTime:Infinity})}catch(e){nonfinite=e instanceof TypeError}
        return[e instanceof Event,e.currentTime,e.timelineTime,e.bubbles,e.composed,e.isTrusted,
            empty.currentTime,empty.timelineTime,illegal,nonfinite,order];
    })())"#).unwrap(), r#"[true,1000,5,true,true,false,null,null,true,true,["bubbles","cancelable","composed","currentTime","timelineTime"]]"#);
}

#[test]
fn animation_handler_properties_share_the_standard_listener_registry() {
    let mut vm = new_parsed_test_vm(
        "https://animation-contract.test/handlers",
        "<!doctype html>",
    );
    assert_eq!(vm.eval(r#"JSON.stringify((()=>{
        const a=new Animation(),trace=[];
        const initial=[a.onfinish,a.oncancel];
        a.addEventListener('cancel',()=>trace.push('first'));
        a.oncancel=()=>trace.push('replaced');
        a.addEventListener('cancel',()=>trace.push('last'));
        a.oncancel=()=>trace.push('property');
        a.dispatchEvent(new Event('cancel'));a.oncancel=123;a.dispatchEvent(new Event('cancel'));
        const getter=Object.getOwnPropertyDescriptor(Animation.prototype,'oncancel').get;
        let illegal=false;try{getter.call(new EventTarget())}catch(e){illegal=e instanceof TypeError}
        return[initial,trace,a.oncancel,illegal,Object.hasOwn(a,'oncancel')];
    })())"#).unwrap(), r#"[[null,null],["first","property","last","first","last"],null,true,false]"#);
}

#[tokio::test]
async fn playback_events_keep_their_enqueue_time_after_seek_and_timeline_replacement() {
    assert_async_sample("<!doctype html><div id=box></div>", r#"
        globalThis.result=null;
        (async()=>{
            const box=document.getElementById('box');
            const a=box.animate({opacity:[0,1]},1000);
            const finished=new Promise(resolve=>a.onfinish=resolve);
            a.finish();a.currentTime=100;a.timeline=null;
            const finish=await finished;
            const b=box.animate({opacity:[0,1]},1000);
            let count=0;b.addEventListener('cancel',()=>++count);
            const cancelled=new Promise(resolve=>b.oncancel=resolve);
            b.cancel();b.timeline=null;
            const cancel=await cancelled;
            return[finish.constructor.name,finish.currentTime,Number.isFinite(finish.timelineTime),finish.target===a,finish.isTrusted,
                cancel.constructor.name,cancel.currentTime,Number.isFinite(cancel.timelineTime),cancel.target===b,cancel.isTrusted,count];
        })().then(v=>result=JSON.stringify(v),e=>result=String(e));
    "#, r#"["AnimationPlaybackEvent",1000,true,true,true,"AnimationPlaybackEvent",null,true,true,true,1]"#).await;
}

#[tokio::test]
async fn borrowed_playback_commands_keep_the_wrappers_promise_realm() {
    assert_async_sample("<!doctype html><div id=box></div>", r#"
        globalThis.result=null;
        (async()=>{
            const f=document.createElement('iframe');
            await new Promise(resolve=>{f.onload=resolve;f.srcdoc='<!doctype html><body></body>';document.body.append(f)});
            const w=f.contentWindow;
            const a=new w.Animation(new w.KeyframeEffect(document.getElementById('box'),{opacity:[0,1]},1000),document.timeline);
            Animation.prototype.play.call(a);const ready=a.ready;
            Animation.prototype.finish.call(a);const finished=a.finished;
            Animation.prototype.pause.call(a);a.currentTime=100;const renewed=a.finished;
            return[ready.constructor===w.Promise,renewed.constructor===w.Promise,ready.constructor===Promise,renewed===finished];
        })().then(v=>result=JSON.stringify(v),e=>result=String(e));
    "#, r#"[true,true,false,false]"#).await;
}

#[tokio::test]
async fn retiring_a_creator_stops_its_promises_but_keeps_live_parent_event_handlers() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-contract.test/retired-creator-events",
        "<!doctype html><div id=box></div>",
        &loader,
    );
    vm.eval(r#"
        globalThis.initialized=false;globalThis.result=null;
        globalThis.readyStatus='pending';globalThis.finishedStatus='pending';globalThis.count=0;
        (async()=>{
            const f=document.createElement('iframe');
            await new Promise(resolve=>{f.onload=resolve;f.srcdoc='<!doctype html><body></body>';document.body.append(f)});
            const w=f.contentWindow;
            globalThis.a=new w.Animation(new w.KeyframeEffect(document.getElementById('box'),{opacity:[0,1]},1000),document.timeline);
            a.finished.then(()=>finishedStatus='resolved',e=>finishedStatus=e.name);
            a.pause();a.ready.then(()=>readyStatus='resolved',e=>readyStatus=e.name);
            a.addEventListener('finish',()=>++count);
            a.onfinish=e=>result=JSON.stringify([readyStatus,finishedStatus,count,e.currentTime,e.target===a,a.playState,a.currentTime]);
            f.remove();initialized=true;
        })();
    "#).unwrap();
    // The VM executor services rendering explicitly; wait for the pending pause
    // to commit after retirement, instead of awaiting a browser rAF callback.
    wait_for_css_events(
        &mut vm,
        &loader,
        "String(initialized && !a.pending)",
        "true",
    )
    .await;
    assert_eq!(
        vm.eval("a.dispatchEvent(new AnimationPlaybackEvent('finish')); String(count)")
            .unwrap(),
        "0"
    );
    vm.eval("a.finish()").unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "String(result)",
        r#"["pending","pending",1,1000,true,"finished",1000]"#,
    )
    .await;
}

#[tokio::test]
async fn committed_finish_survives_retirement_of_the_creator_frame() {
    assert_async_sample(
        "<!doctype html><div id=box></div>",
        r#"
        globalThis.result = null;
        (async () => {
            const frame = document.createElement('iframe');
            await new Promise(resolve => {
                frame.onload = resolve;
                frame.srcdoc = '<p>creator</p>';
                document.body.append(frame);
            });
            const w = frame.contentWindow;
            const effect = new w.KeyframeEffect(document.getElementById('box'), {opacity:[0,1]}, 1000);
            const a = new w.Animation(effect, document.timeline);
            a.play();
            await a.ready;
            a.onfinish = event => result = JSON.stringify([event.target === a, event.currentTime]);
            a.finish();
            frame.remove();
        })().catch(error => result = String(error));
        "#,
        "[true,1000]",
    ).await;
}

#[tokio::test]
async fn an_old_service_owner_cannot_consume_finish_after_an_animation_moves() {
    use crate::native_bridge::{OwnerDispatchScope, animation::service::dispatch_animation_update};
    use std::time::{Duration, Instant};

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-contract.test/service-owner-migration",
        "<!doctype html><div id=box></div>",
        &loader,
    );
    vm.eval(r#"
        globalThis.events = [];
        (async () => {
            const frame = () => new Promise(resolve => {
                const iframe = document.createElement('iframe');
                iframe.onload = () => resolve(iframe);
                iframe.srcdoc = '<body>Frame</body>';
                document.body.append(iframe);
            });
            const creator = await frame();
            globalThis.destination = await frame();
            const w = creator.contentWindow;
            const effect = new w.KeyframeEffect(document.getElementById('box'), {opacity: [0, 1]}, 60000);
            globalThis.motion = new w.Animation(effect, document.timeline);
            motion.addEventListener('finish', event => events.push([event.currentTime, event.target === motion]));
            motion.play();
            creator.remove();
        })();
    "#).unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "String(!!globalThis.motion && !motion.pending)",
        "true",
    )
    .await;

    vm.eval(
        "motion.effect.target = destination.contentDocument.body; motion.timeline = destination.contentDocument.timeline;",
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, host| {
        let runtime = unsafe { &*host };
        let global = scope.get_current_context().global(scope);
        let motion = global
            .get(scope, crate::util::v8str(scope, "motion").into())
            .unwrap();
        let motion = v8::Local::<v8::Object>::try_from(motion).unwrap();
        let instance = crate::animation_bindings::lookup_instance(scope, motion).unwrap();
        let service = instance.borrow().service_owner.unwrap();
        let OwnerDispatchScope::Child(frame) = service.dispatch_scope() else {
            panic!("the iframe timeline should service the animation");
        };
        let parent = runtime.current_window_document_task_target(scope).unwrap();
        let _sample = runtime
            .common
            .animation_clock
            .enter_script_time(Instant::now() + Duration::from_secs(61));

        // The original Document can still have a pending timeline task. Run
        // it first, once the animation would finish on this time sample.
        dispatch_animation_update(
            scope,
            host,
            runtime.document_handle(),
            parent.owner(),
            false,
        );
        let context = runtime
            .child_browsing_context_relevant_context(scope, frame)
            .unwrap();
        {
            let scope = &mut v8::ContextScope::new(scope, context);
            let dispatch = service.dispatch_scope();
            let previous = dispatch.enter(scope);
            let document = runtime
                .child_browsing_context_document_handle(frame)
                .unwrap();
            dispatch_animation_update(scope, host, document, service.owner(), false);
            dispatch.restore(scope, previous);
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval("JSON.stringify(events)").unwrap(), "[[60000,true]]");
}

#[tokio::test]
async fn css_finish_snapshots_have_a_timeline_before_the_first_wrapper_exists() {
    for timing in [
        "0s linear both",
        "100ms linear -200ms both",
        "20ms linear both",
    ] {
        let script = format!(
            r#"
            globalThis.result=null;
            (async()=>{{
                const style=document.head.appendChild(document.createElement('style'));
                style.textContent='@keyframes fade{{from{{opacity:0}}to{{opacity:1}}}}';
                const box=document.body.appendChild(document.createElement('div'));
                box.style.animation='fade {timing}';
                getComputedStyle(box).opacity;
                const a=box.getAnimations()[0];
                const e=await new Promise(resolve=>a.onfinish=resolve);
                return[e.constructor.name,Number.isFinite(e.timelineTime),e.target===a,e.isTrusted];
            }})().then(v=>result=JSON.stringify(v),e=>result=String(e));
            "#
        );
        assert_async_sample(
            "<!doctype html><html><head></head><body></body></html>",
            &script,
            r#"["AnimationPlaybackEvent",true,true,true]"#,
        )
        .await;
    }
}

#[tokio::test]
async fn early_css_finish_keeps_its_explicit_finish_snapshot_after_detach() {
    assert_async_sample("<!doctype html><html><head></head><body></body></html>", r#"
        globalThis.result=null;
        (async()=>{
            document.head.appendChild(document.createElement('style')).textContent='@keyframes fade{from{opacity:0}to{opacity:1}}';
            const box=document.body.appendChild(document.createElement('div'));
            box.style.animation='fade 0s linear both';
            getComputedStyle(box).opacity;
            const a=box.getAnimations()[0];
            let count=0;
            const finished=new Promise(resolve=>a.onfinish=e=>{++count;resolve(e)});
            a.finish();a.finish();
            a.timeline=null;
            const e=await finished;
            await box.animate([],{duration:1}).finished;
            return[e.currentTime,Number.isFinite(e.timelineTime),e.target===a,a.timeline===null,count];
        })().then(v=>result=JSON.stringify(v),e=>result=String(e));
    "#, "[0,true,true,true,1]").await;
}

#[tokio::test]
async fn early_child_css_finish_uses_its_documents_native_timeline() {
    assert_async_sample("<!doctype html><html><head></head><body></body></html>", r#"
        globalThis.result=null;
        (async()=>{
            const frame=document.createElement('iframe');
            await new Promise(resolve=>{frame.onload=resolve;frame.srcdoc='<!doctype html><html><head></head><body></body></html>';document.body.append(frame)});
            const doc=frame.contentDocument;
            doc.head.appendChild(doc.createElement('style')).textContent='@keyframes fade{from{opacity:0}to{opacity:1}}';
            const box=doc.body.appendChild(doc.createElement('div'));
            box.style.animation='fade 0s linear both';
            frame.contentWindow.getComputedStyle(box).opacity;
            const a=box.getAnimations()[0];
            const e=await new Promise(resolve=>a.onfinish=resolve);
            return[e.currentTime,Number.isFinite(e.timelineTime),e.target===a,a.timeline===doc.timeline];
        })().then(v=>result=JSON.stringify(v),e=>result=String(e));
    "#, "[0,true,true,true]").await;
}

#[tokio::test]
async fn normal_finish_captures_at_the_microtask_while_explicit_finish_keeps_its_snapshot() {
    for (commands, expected) in [
        ("a.currentTime=1000;a.currentTime=2000", 2000),
        ("a.finish();a.currentTime=2000", 1000),
        ("a.currentTime=1000;a.finish();a.currentTime=2000", 1000),
        (
            "a.currentTime=1000;a.currentTime=2000;a.currentTime=1500",
            1500,
        ),
    ] {
        assert_async_sample("<!doctype html><div id=box></div>", &format!(r#"
            globalThis.result=null;
            (async()=>{{
                const a=document.getElementById('box').animate({{opacity:[0,1]}},{{duration:1000,fill:'both'}});
                await a.ready;
                const finished=new Promise(resolve=>a.onfinish=resolve);
                {commands};
                const e=await finished;
                return[e.currentTime,Number.isFinite(e.timelineTime),e.target===a,e.isTrusted];
            }})().then(value=>result=JSON.stringify(value),error=>result=String(error));
        "#), &format!("[{expected},true,true,true]")).await;
    }
}

#[tokio::test]
async fn finish_notification_microtask_keeps_the_snapshot_across_later_seeks() {
    for next in [2000, 500] {
        assert_async_sample(
            "<!doctype html><div id=box></div>",
            &format!(r#"
                globalThis.result = null;
                (async () => {{
                    const a = box.animate({{opacity:[0,1]}}, 1000);
                    await a.ready;
                    const finished = a.finished;
                    let resolved = false;
                    finished.then(() => resolved = true);
                    const event = new Promise(resolve => a.onfinish = resolve);
                    a.currentTime = 1000;
                    await Promise.resolve();
                    a.currentTime = {next};
                    await Promise.resolve();
                    const resolvedBeforeDispatch = resolved;
                    const samePromise = a.finished === finished;
                    if ({next} === 500) {{
                        a.pause();
                        a.currentTime = 500;
                    }}
                    return [resolvedBeforeDispatch, samePromise, (await event).currentTime];
                }})().then(value => result = JSON.stringify(value), error => result = String(error));
            "#),
            if next == 2000 { "[true,true,1000]" } else { "[true,false,1000]" },
        ).await;
    }
}

#[tokio::test]
async fn start_time_positioning_shares_normal_and_explicit_finish_notification_rules() {
    for (commands, expected) in [
        ("a.startTime=document.timeline.currentTime-2000", 2000),
        (
            "a.startTime=document.timeline.currentTime-2000;a.currentTime=2500",
            2500,
        ),
        (
            "a.startTime=document.timeline.currentTime-2000;a.finish();a.currentTime=2500",
            1000,
        ),
        (
            "a.playbackRate=-1;a.currentTime=500;a.startTime=document.timeline.currentTime-500",
            -500,
        ),
    ] {
        // startTime is derived by subtracting floating-point timeline values.
        // Compare at nanosecond precision; direct seek/finish tests stay exact.
        assert_async_sample("<!doctype html><div id=box></div>", &format!(r#"
            globalThis.result=null;
            (async()=>{{
                const a=document.getElementById('box').animate({{opacity:[0,1]}},{{duration:1000,fill:'both'}});
                await a.ready;
                const finished=new Promise(resolve=>a.onfinish=resolve);
                {commands};
                const e=await finished;
                return[Number(e.currentTime.toFixed(6)),Number.isFinite(e.timelineTime),e.target===a,e.isTrusted];
            }})().then(value=>result=JSON.stringify(value),error=>result=String(error));
        "#), &format!("[{expected},true,true,true]")).await;
    }
}

#[tokio::test]
async fn an_unpublished_finish_is_aborted_when_seek_leaves_the_finished_state() {
    assert_async_sample(
        "<!doctype html><div id=box></div>",
        r#"
        globalThis.result=null;
        (async()=>{
            const box=document.getElementById('box');
            const a=box.animate({opacity:[0,1]},{duration:1000,fill:'both'});await a.ready;
            let count=0;a.onfinish=()=>++count;
            a.currentTime=1000;a.currentTime=2000;a.currentTime=500;a.pause();a.currentTime=500;await a.ready;
            await box.animate([],{duration:1}).finished;
            return[count,a.playState,a.currentTime];
        })().then(value=>result=JSON.stringify(value),error=>result=String(error));
    "#,
        r#"[0,"paused",500]"#,
    )
    .await;
}
