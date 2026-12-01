use super::*;

#[test]
fn animation_constructor_defaults_an_undefined_timeline() {
    assert_sample(
        "<!doctype html><div id=box></div>",
        r#"
        const effect = new KeyframeEffect(box, {opacity: [0, 1]}, 1000);
        const implicit = new Animation(effect);
        const forwarded = new Animation(effect, undefined);
        const detached = new Animation(effect, null);
        JSON.stringify([
            implicit.timeline === document.timeline,
            forwarded.timeline === document.timeline,
            detached.timeline === null
        ]);
        "#,
        "[true,true,true]",
    );
}

#[test]
fn timing_constructors_use_a_union_and_update_timing_uses_a_dictionary() {
    assert_sample(
        "<!doctype html><div id=box data-duration=500></div>",
        r#"
        const frames = {opacity: [0, 1]};
        const constructed = new KeyframeEffect(box, frames, "1000");
        const animated = box.animate(frames, box.dataset.duration);
        let error;
        try { constructed.updateTiming(250); } catch (e) { error = e.name; }
        const unchanged = constructed.getTiming().duration;
        constructed.updateTiming({duration: 60});
        JSON.stringify([
            unchanged, animated.effect.getTiming().duration, error, constructed.getTiming().duration
        ]);
        "#,
        r#"[1000,500,"TypeError",60]"#,
    );
}

#[tokio::test]
async fn setting_start_time_completes_pending_play_on_a_detached_css_timeline() {
    assert_async_sample(
        r#"<!doctype html><style>
            @keyframes fade { from { opacity: 0 } to { opacity: 1 } }
            #box { animation: fade 100s linear both paused }
            </style><div id=box></div>"#,
        r#"
        globalThis.result = null;
        (async () => {
            const a = box.getAnimations()[0];
            box.style.animationTimeline = 'none';
            const detached = a.timeline === null;
            a.play();
            const wasPending = a.pending;
            let ready = 'pending';
            a.ready.then(() => ready = 'resolved');
            a.startTime = 123;
            await Promise.resolve();
            return [detached, wasPending, a.startTime, a.pending, ready];
        })().then(value => result = JSON.stringify(value), error => result = String(error));
        "#,
        r#"[true,true,123,false,"resolved"]"#,
    )
    .await;
}

#[test]
fn timing_snapshots_keep_authored_auto_and_sample_final_iterations() {
    let mut vm = new_parsed_test_vm(
        "https://animation-contract.test/timing-snapshots",
        "<!doctype html><div id=box></div>",
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    assert_eq!(
        vm.eval(
            r#"
            const effect = new KeyframeEffect(null, []);
            const specified = effect.getTiming();
            const computed = effect.getComputedTiming();
            const results = [[specified.duration, specified.fill,
                computed.duration, computed.fill, computed.currentIteration]];
            for (const options of [
                {duration: 700, iterations: 3, fill: 'forwards'},
                {duration: 1000, iterations: 0, iterationStart: 1, fill: 'both'},
                {duration: 0, iterations: Infinity, fill: 'forwards'},
            ]) {
                const animation = box.animate({opacity: [0, 1]}, options);
                animation.finish();
                const timing = animation.effect.getComputedTiming();
                const opacity = getComputedStyle(box).opacity;
                animation.commitStyles();
                results.push([animation.currentTime, timing.progress,
                    String(timing.currentIteration), opacity, box.style.opacity]);
                animation.cancel();
                box.style.removeProperty('opacity');
            }
            JSON.stringify(results);
        "#
        )
        .unwrap(),
        r#"[["auto","auto",0,"none",null],[2100,1,"2","1","1"],[0,0,"1","0","0"],[0,1,"Infinity","1","1"]]"#
    );
}

// The executor harness services rendering tasks explicitly. Browser-level
// differential cases use requestAnimationFrame; here each stage waits for its
// observable event and then verifies that draining adds no duplicate events.
#[tokio::test]
async fn css_timeline_detach_and_reattach_commit_cancel_and_restart() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for transition in [false, true] {
        let mut vm = new_parsed_page_task_executor_test_vm(
            "https://animation-contract.test/timeline-events",
            "<!doctype html><style>@keyframes fixed{from,to{opacity:1}}#box{opacity:0;transition:opacity 100s linear}</style><div id=box></div>",
            &loader,
        );
        vm.eval(r#"
            globalThis.trace=[];
            globalThis.box=document.getElementById('box');
            for(const type of ['animationstart','animationcancel','transitionrun','transitionstart','transitioncancel'])
                box.addEventListener(type,event=>trace.push(event.type));
            getComputedStyle(box).opacity;
        "#).unwrap();
        vm.eval(if transition {
            "box.style.opacity='1';globalThis.a=box.getAnimations()[0]"
        } else {
            "box.style.animation='fixed 100s linear both';globalThis.a=box.getAnimations()[0]"
        })
        .unwrap();
        let started = if transition {
            "transitionrun|transitionstart"
        } else {
            "animationstart"
        };
        wait_for_css_events(&mut vm, &loader, "trace.join('|')", started).await;
        vm.eval("trace.length=0;a.timeline=null").unwrap();
        let cancelled = if transition {
            "transitioncancel"
        } else {
            "animationcancel"
        };
        wait_for_css_events(&mut vm, &loader, "trace.join('|')", cancelled).await;
        vm.eval("trace.length=0;a.timeline=document.timeline")
            .unwrap();
        wait_for_css_events(&mut vm, &loader, "trace.join('|')", started).await;
        vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
            .await
            .unwrap();
        assert_eq!(vm.eval("trace.join('|')").unwrap(), started);
    }
}

#[tokio::test]
async fn replaying_a_cancelled_transition_emits_run_before_start() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-contract.test/transition-replay",
        "<!doctype html><div id=box style='opacity:0;transition:opacity 100s linear'></div>",
        &loader,
    );
    vm.eval(
        r#"
        globalThis.trace=[];
        const box=document.getElementById('box');
        for(const type of ['transitionrun','transitionstart','transitioncancel'])
            box.addEventListener(type,event=>trace.push(event.type));
        getComputedStyle(box).opacity;box.style.opacity='1';globalThis.a=box.getAnimations()[0];
    "#,
    )
    .unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "trace.join('|')",
        "transitionrun|transitionstart",
    )
    .await;
    vm.eval("trace.length=0;a.finished.catch(()=>{});a.cancel()")
        .unwrap();
    wait_for_css_events(&mut vm, &loader, "trace.join('|')", "transitioncancel").await;
    vm.eval("trace.length=0;a.play()").unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "trace.join('|')",
        "transitionrun|transitionstart",
    )
    .await;
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 32)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("trace.join('|')").unwrap(),
        "transitionrun|transitionstart"
    );
}

fn assert_sample(html: &str, script: &str, expected: &str) {
    let mut vm = new_parsed_test_vm("https://animation-contract.test/sampling", html);
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let actual = vm.eval(script).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&actual).unwrap(),
        serde_json::from_str::<serde_json::Value>(expected).unwrap()
    );
}

pub(super) async fn assert_async_sample(html: &str, script: &str, expected: &str) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-contract.test/async-sampling",
        html,
        &loader,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    vm.eval(script).unwrap();
    wait_for_css_events(&mut vm, &loader, "String(globalThis.result)", expected).await;
}

#[test]
fn zero_rate_start_hold() {
    assert_sample(
        r###"<!doctype html><style></style><div id="box"></div>"###,
        r###"JSON.stringify((()=>{const el=document.getElementById("box");const a=new Animation(new KeyframeEffect(el,{opacity:[0,1]},1000));a.currentTime=500;a.playbackRate=0;a.startTime=123;return[a.currentTime,a.startTime,a.playState];})())"###,
        r###"[500,123,"running"]"###,
    );
}

#[tokio::test]
async fn idle_cancel_finished() {
    assert_async_sample(r###"<!doctype html><style></style><div id="box"></div>"###, r###"globalThis.result=null; (async()=>{const el=document.getElementById("box");const a=new Animation(new KeyframeEffect(el,{opacity:[0,1]},1000));const p=a.finished;let r="pending";p.then(()=>r="resolved",e=>r=e.name);a.cancel();await Promise.resolve();return[r,a.finished===p];})().then(value=>result=JSON.stringify(value),error=>result=JSON.stringify({error:error.name,message:error.message}));"###, r###"["pending",true]"###).await;
}

#[tokio::test]
async fn repeated_cancel_finished() {
    assert_async_sample(r###"<!doctype html><style></style><div id="box"></div>"###, r###"globalThis.result=null; (async()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},1000);a.finished.catch(()=>{});a.cancel();const p=a.finished;let r="pending";p.then(()=>r="resolved",e=>r=e.name);a.cancel();await Promise.resolve();return[r,a.finished===p];})().then(value=>result=JSON.stringify(value),error=>result=JSON.stringify({error:error.name,message:error.message}));"###, r###"["pending",true]"###).await;
}

#[tokio::test]
async fn pending_cancel_ready() {
    assert_async_sample(r###"<!doctype html><style></style><div id="box"></div>"###, r###"globalThis.result=null; (async()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},1000);a.finished.catch(()=>{});const p=a.ready;let r="pending";p.then(()=>r="resolved",e=>r=e.name);a.cancel();await Promise.resolve();return[r,a.ready===p];})().then(value=>result=JSON.stringify(value),error=>result=JSON.stringify({error:error.name,message:error.message}));"###, r###"["AbortError",false]"###).await;
}

#[test]
fn reverse_steps_4_end_() {
    assert_sample(
        r###"<!doctype html><style></style><div id="box"></div>"###,
        r###"JSON.stringify((()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},{duration:1000,delay:1000,fill:"both",direction:"reverse",easing:"steps(4,end)"});a.pause();a.currentTime=0;return getComputedStyle(el).opacity;})())"###,
        r###""1""###,
    );
}

#[test]
fn reverse_steps_4_start_() {
    assert_sample(
        r###"<!doctype html><style></style><div id="box"></div>"###,
        r###"JSON.stringify((()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},{duration:1000,delay:1000,fill:"both",direction:"reverse",easing:"steps(4,start)"});a.pause();a.currentTime=2500;return getComputedStyle(el).opacity;})())"###,
        r###""0""###,
    );
}

#[test]
fn zero_duration_normal() {
    assert_sample(
        r###"<!doctype html><style></style><div id="box"></div>"###,
        r###"JSON.stringify((()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},{duration:0,delay:1000,iterations:0.5,direction:"normal",fill:"both"});a.pause();a.currentTime=0;return getComputedStyle(el).opacity;})())"###,
        r###""0""###,
    );
}

#[test]
fn zero_duration_alternate() {
    assert_sample(
        r###"<!doctype html><style></style><div id="box"></div>"###,
        r###"JSON.stringify((()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},{duration:0,delay:1000,iterations:1,direction:"alternate",fill:"both"});a.pause();a.currentTime=0;return getComputedStyle(el).opacity;})())"###,
        r###""0""###,
    );
}

#[test]
fn finish_reverse_infinite() {
    assert_sample(
        r###"<!doctype html><style></style><div id="box"></div>"###,
        r###"JSON.stringify((()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},{duration:1000,iterations:Infinity});a.playbackRate=-1;a.currentTime=500;a.finish();return[a.currentTime,a.playState];})())"###,
        r###"[0,"finished"]"###,
    );
}

#[test]
fn unresolved_null_noop() {
    assert_sample(
        r###"<!doctype html><style></style><div id="box"></div>"###,
        r###"JSON.stringify((()=>{const el=document.getElementById("box");const a=new Animation(new KeyframeEffect(el,{opacity:[0,1]},1000),null);a.startTime=0;a.currentTime=null;return[a.currentTime,a.playState];})())"###,
        r###"[null,"running"]"###,
    );
}

#[tokio::test]
async fn idle_negative_pause() {
    assert_async_sample(r###"<!doctype html><style></style><div id="box"></div>"###, r###"globalThis.result=null; (async()=>{const el=document.getElementById("box");const a=new Animation(new KeyframeEffect(el,{opacity:[0,1]},1000));a.playbackRate=-1;a.pause();await a.ready;return a.currentTime;})().then(value=>result=JSON.stringify(value),error=>result=JSON.stringify({error:error.name,message:error.message}));"###, r###"1000"###).await;
}

#[test]
fn idle_negative_infinite_pause() {
    assert_sample(
        r###"<!doctype html><style></style><div id="box"></div>"###,
        r###"JSON.stringify((()=>{const el=document.getElementById("box");const a=new Animation(new KeyframeEffect(el,{opacity:[0,1]},{duration:1000,iterations:Infinity}));a.playbackRate=-1;try{a.pause();return "no exception"}catch(e){return e.name}})())"###,
        r###""InvalidStateError""###,
    );
}

#[tokio::test]
async fn rewind_play_negative() {
    assert_async_sample(r###"<!doctype html><style></style><div id="box"></div>"###, r###"globalThis.result=null; (async()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},1000);await a.ready;a.currentTime=-500;a.play();return a.currentTime;})().then(value=>result=JSON.stringify(value),error=>result=JSON.stringify({error:error.name,message:error.message}));"###, r###"0"###).await;
}

#[tokio::test]
async fn rewind_reverse_overflow() {
    assert_async_sample(r###"<!doctype html><style></style><div id="box"></div>"###, r###"globalThis.result=null; (async()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},1000);await a.ready;a.currentTime=2000;a.reverse();return a.currentTime;})().then(value=>result=JSON.stringify(value),error=>result=JSON.stringify({error:error.name,message:error.message}));"###, r###"1000"###).await;
}

#[tokio::test]
async fn duration_shrink() {
    assert_async_sample(r###"<!doctype html><style></style><div id="box"></div>"###, r###"globalThis.result=null; (async()=>{const el=document.getElementById("box");const a=el.animate({opacity:[0,1]},1000);await a.ready;a.currentTime=800;a.effect.updateTiming({duration:500});return a.currentTime;})().then(value=>result=JSON.stringify(value),error=>result=JSON.stringify({error:error.name,message:error.message}));"###, r###"800"###).await;
}

#[tokio::test]
async fn timeline_inactivation() {
    assert_async_sample(r###"<!doctype html><style></style><div id="box"></div>"###, r###"globalThis.result=null; (async()=>{const el=document.getElementById("box");const f=document.createElement("iframe");await new Promise(r=>{f.onload=r;f.srcdoc="<p>child</p>";document.body.append(f)});const a=new Animation(new KeyframeEffect(el,{opacity:[0,1]},10000),f.contentDocument.timeline);a.play();await a.ready;f.remove();return[a.timeline.currentTime,a.currentTime];})().then(value=>result=JSON.stringify(value),error=>result=JSON.stringify({error:error.name,message:error.message}));"###, r###"[null,null]"###).await;
}
