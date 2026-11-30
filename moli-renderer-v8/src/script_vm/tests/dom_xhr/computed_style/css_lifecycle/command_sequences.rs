use super::playback_contracts::assert_async_sample;

const HTML: &str = "<!doctype html><div id=box></div>";

#[tokio::test]
async fn play_pause_cancel_keeps_then_rejects_the_pending_ready() {
    assert_async_sample(HTML, r#"
        globalThis.result=null;
        (async()=>{
            const a=new Animation(new KeyframeEffect(document.getElementById('box'),{opacity:[0,1]},1000));
            a.finished.catch(()=>{});
            a.play();const ready=a.ready;
            a.pause();const pending=[a.pending,a.playState,a.ready===ready];
            a.cancel();
            const outcome=await ready.then(()=> 'resolved',e=>e.name);
            await a.ready;
            return [pending,outcome,a.ready===ready,a.playState];
        })().then(v=>result=JSON.stringify(v));
    "#, r#"[[true,"paused",true],"AbortError",false,"idle"]"#).await;
}

#[tokio::test]
async fn pending_pause_switches_to_play_without_replacing_ready() {
    assert_async_sample(HTML, r#"
        globalThis.result=null;
        (async()=>{
            const a=new Animation(new KeyframeEffect(document.getElementById('box'),{opacity:[0,1]},1000));
            a.pause();const ready=a.ready;
            const pause=[a.pending,a.playState];
            a.play();const play=[a.pending,a.playState,a.ready===ready];
            await ready;
            const done=[a.pending,a.playState,a.ready===ready];
            a.cancel();return [pause,play,done];
        })().then(v=>result=JSON.stringify(v));
    "#, r#"[[true,"paused"],[true,"running",true],[false,"running",true]]"#).await;
}

#[tokio::test]
async fn repeated_play_clears_pending_play_without_settling_ready() {
    assert_async_sample(
        HTML,
        r#"
        globalThis.result = null;
        (async () => {
            const a = document.getElementById('box').animate({opacity: [0, 1]}, 100000);
            await a.ready;
            a.pause();
            a.play();
            const ready = a.ready;
            let outcome = 'pending';
            ready.then(() => outcome = 'resolved', error => outcome = error.name);
            const initiallyPending = a.pending;
            a.play();
            const stillPending = a.pending;
            a.cancel();
            await Promise.resolve();
            return [initiallyPending, stillPending, a.ready === ready, outcome];
        })().then(value => result = JSON.stringify(value), error => result = String(error));
        "#,
        r#"[true,false,true,"pending"]"#,
    )
    .await;
}

#[tokio::test]
async fn css_play_state_changes_share_pending_ready_until_completion() {
    assert_async_sample(
        "<!doctype html><style>@keyframes fade{from{opacity:0}to{opacity:1}}</style><div id=box></div>",
        r#"
        globalThis.result = null;
        (async () => {
            const box = document.getElementById('box');
            box.style.animation = 'fade 100s linear both paused';
            const a = box.getAnimations()[0];
            const initial = a.ready;
            await initial;

            box.style.animationPlayState = 'running';
            const ready = a.ready;
            const running = [a.playState, a.pending, ready !== initial];
            box.style.animationPlayState = 'paused';
            const pausing = [a.playState, a.pending, a.ready === ready];
            await ready;
            const paused = [a.playState, a.pending, a.ready === ready];

            box.style.animationPlayState = 'running';
            const resumed = a.ready;
            const newReady = resumed !== ready;
            a.cancel();
            const outcome = await resumed.then(() => 'resolved', error => error.name);
            return [running, pausing, paused, newReady, outcome, await a.ready === a];
        })().then(value => result = JSON.stringify(value), error => result = String(error));
        "#,
        r#"[["running",true,true],["paused",true,true],["paused",false,true],true,"AbortError",true]"#,
    )
    .await;
}

#[tokio::test]
async fn seek_completes_pending_pause_without_an_active_timeline() {
    assert_async_sample(HTML, r#"
        globalThis.result=null;
        (async()=>{
            const a=new Animation(new KeyframeEffect(document.getElementById('box'),{opacity:[0,1]},1000),null);
            const initial=a.ready;
            a.pause();const ready=a.ready;
            await Promise.resolve();
            const pending=[a.pending,a.playState,a.ready===initial];
            a.currentTime=500;
            const seek=[a.pending,a.currentTime,a.ready===ready];
            await ready;
            return [pending,seek];
        })().then(v=>result=JSON.stringify(v));
    "#, r#"[[true,"paused",false],[false,500,true]]"#).await;
}

#[tokio::test]
async fn running_pause_has_one_new_ready_and_one_completion() {
    assert_async_sample(
        HTML,
        r#"
        globalThis.result=null;
        (async()=>{
            const a=document.getElementById('box').animate({opacity:[0,1]},10000);
            await a.ready;const running=a.ready;
            a.pause();const ready=a.ready;
            const first=[a.pending,a.playState,ready===running];
            a.pause();const second=[a.pending,a.ready===ready];
            await ready;
            const done=[a.pending,a.playState,a.ready===ready];
            a.cancel();return [first,second,done];
        })().then(v=>result=JSON.stringify(v));
    "#,
        r#"[[true,"paused",false],[true,true],[false,"paused",true]]"#,
    )
    .await;
}

#[tokio::test]
async fn native_css_cancellation_rejects_the_pending_pause() {
    assert_async_sample("<!doctype html><style>@keyframes fade{from{opacity:0}to{opacity:1}}#box{animation:fade 100s linear}</style><div id=box></div>", r#"
        globalThis.result=null;
        (async()=>{
            const box=document.getElementById('box');
            const a=box.getAnimations()[0];
            await a.ready;
            a.pause();const ready=a.ready;
            box.style.animationName='none';
            const replacement=a.ready;
            const outcome=await ready.then(()=> 'resolved',e=>e.name);
            return [outcome,a.playState,replacement!==ready,await replacement===a];
        })().then(v=>result=JSON.stringify(v));
    "#, r#"["AbortError","idle",true,true]"#).await;
}

#[tokio::test]
async fn cancelled_promises_remain_rejected_without_unhandled_notifications() {
    use super::*;
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation-contract.test/cancelled-promises",
        HTML,
        &loader,
    );
    vm.eval(
        r#"
        globalThis.unhandled=[];
        const ordinary=new Error('ordinary');
        window.addEventListener('unhandledrejection',e=>{
            unhandled.push(e.reason===ordinary?'ordinary':e.reason.name);
            e.preventDefault();
        });
        const a=document.getElementById('box').animate({opacity:[0,1]},1000);
        globalThis.old=[a.ready,a.finished];
        a.cancel();
        Promise.reject(ordinary);
    "#,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 64)
        .await
        .unwrap();
    assert_eq!(vm.eval("unhandled.join('|')").unwrap(), "ordinary");
    vm.eval(
        r#"
        globalThis.result=null;
        Promise.all(old.map(p=>p.then(()=> 'resolved',e=>e.name)))
            .then(values=>result=values.join('|'));
    "#,
    )
    .unwrap();
    vm.drain_ready_page_task_executor_turns_for_setup(&loader, 64)
        .await
        .unwrap();
    assert_eq!(vm.eval("String(result)").unwrap(), "AbortError|AbortError");
}
