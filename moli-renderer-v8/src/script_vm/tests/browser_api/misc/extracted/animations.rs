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
fn animation_constructor_values_use_their_window_realm() {
    let mut vm = new_parsed_test_vm(
        "https://animation-construction.test/",
        "<!doctype html><body></body>",
    );
    let result = vm
        .eval(
            r#"
            (() => {
              const frame = document.body.appendChild(document.createElement("iframe"));
              const realm = frame.contentWindow;
              const target = realm.document.body;
              const timeline = realm.document.timeline;
              const effect = new realm.KeyframeEffect(target, [{ opacity: 0 }, { opacity: 1 }]);
              const animation = new realm.Animation(effect, timeline);
              const initial = animation.id === "" && animation.playState === "idle"
                && !animation.pending && animation.timeline === timeline;
              const promises = animation.ready instanceof realm.Promise
                && animation.finished instanceof realm.Promise
                && !(animation.ready instanceof Promise);
              const handler = () => {};
              animation.id = "retained";
              animation.timeline = null;
              animation.onfinish = handler;
              const updated = effect.setKeyframes([{ opacity: 0.5 }]) === undefined;
              return initial && promises && animation.id === "retained"
                && animation.timeline === null && animation.onfinish === handler
                && animation.effect === effect && effect instanceof realm.KeyframeEffect
                && effect.target === target && updated;
            })()
            "#,
        )
        .unwrap();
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
            const members = ['playState', 'pending', 'effect', 'timeline'];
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

#[tokio::test]
async fn animation_internal_callback_state_ignores_public_spoofing() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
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
                { duration: 1, fill: "forwards" }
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

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if vm.eval("__animationCallbackEvents.length").unwrap() == "1" {
                break;
            }
            if !vm
                .run_one_oldest_ready_page_task_executor_turn(&loader)
                .await
                .unwrap()
            {
                assert!(vm.wait_for_rendering_or_task().await);
            }
        }
    })
    .await
    .expect("native animation completion must settle the actual finished promise");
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
                [Element.prototype, "animate", 0],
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
        r#"{"descriptors":["animate:function:animate:0:0:true:true:true","getAnimations:function:getAnimations:0:0:true:true:true","setKeyframes:function:setKeyframes:1:1:true:true:true","play:function:play:0:0:true:true:true","pause:function:pause:0:0:true:true:true","cancel:function:cancel:0:0:true:true:true","finish:function:finish:0:0:true:true:true","reverse:function:reverse:0:0:true:true:true","commitStyles:function:commitStyles:0:0:true:true:true"],"setKeyframesResult":true,"animationInstance":true,"animationState":"running","animationsIsArray":true}"#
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
#[test]
fn animation_private_slots_ignore_reflection_and_spoofing() {
    let mut vm = new_parsed_test_vm(
        "https://animations-declared-slots.test/page.html",
        "<!doctype html><body><div id=\"target\"></div></body>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const target = document.getElementById("target");
              const realEffect = new KeyframeEffect(target, [
                { backgroundImage: "url(real.png)" }, { backgroundImage: "url(real.png)" }
              ], {duration:1000,fill:"both"});
              const animation = new Animation(realEffect, document.timeline);
              let onfinishCount = 0;
              animation.onfinish = () => {
                onfinishCount += 1;
              };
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
                { backgroundImage: "url(updated.png)" },{ backgroundImage: "url(updated.png)" }
              ]);
              animation.cancel();
              const realAfterCancel = getComputedStyle(target).backgroundImage;
              animation.play();
              const realAfterSetKeyframes = getComputedStyle(target).backgroundImage;
              target.style.backgroundImage = "";

              const fakeAnimation = Object.create(Animation.prototype);
              const fakeEffect = Object.create(KeyframeEffect.prototype);
              let effectRejected=false;
              try {KeyframeEffect.prototype.setKeyframes.call(fakeEffect, [
                { backgroundImage: "url(fake-own.png)" }
              ]);} catch(error) {effectRejected=error instanceof TypeError;}
              if(!effectRejected)throw new Error('unbranded KeyframeEffect must be rejected');
              const fakeEffectOwnSlots = Object.getOwnPropertyNames(fakeEffect)
                .filter(name => name.startsWith("__moliKeyframeEffect"))
                .sort();

              const before = target.style.backgroundImage || "";
              let playRejected=false;
              try {Animation.prototype.play.call(fakeAnimation);}catch(error){playRejected=error instanceof TypeError;}
              if(!playRejected)throw new Error('unbranded Animation must be rejected');
              const afterPlay = target.style.backgroundImage || "";
              const fakeAnimationOwnSlotsAfterPlay = Object.getOwnPropertyNames(fakeAnimation)
                .filter(name => name.startsWith("__moliAnimation"))
                .sort();
              let finish;
              try {
                Animation.prototype.finish.call(fakeAnimation);
                finish = "ok";
              } catch (error) {
                finish = `throw:${error && error.name}`;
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
        r#"{"animationOwnSlots":[],"keyframeOwnSlots":[],"pollutedAnimationOwnSlots":["__moliAnimationEffect","__moliAnimationFinishedResolve","__moliAnimationOnfinish","__moliAnimationPlayState"],"pollutedKeyframeOwnSlots":["__moliKeyframeEffectKeyframes"],"fakeEffectOwnSlots":[],"fakeAnimationOwnSlotsAfterPlay":[],"finish":"throw:TypeError","real":"running|url(\"https://animations-declared-slots.test/real.png\")|ok|finished|0|none|url(\"https://animations-declared-slots.test/updated.png\")","fake":"||"}"#
    );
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

#[test]
fn animation_promise_getters_reject_invalid_receivers() {
    let mut vm = new_storage_html_test_vm(
        "https://animation-promise-getters-reject-invalid-receivers.test/",
    );
    let result = vm
        .evaluate_expression_payload_with_await(
            r#"
(async () => {
    const value = document.body.animate([], 1000);
    for (const name of ["ready", "finished"]) {
        const get = Object.getOwnPropertyDescriptor(Animation.prototype, name).get;
        const promise = get.call(value);
        if (!(promise instanceof Promise) || promise !== value[name]) return name + " identity";
        for (const receiver of [{}, Object.create(value)]) {
            const invalid = get.call(receiver);
            if (!(invalid instanceof Promise) ||
                !await invalid.then(() => false, error => error instanceof TypeError)) {
                return name + " receiver";
            }
        }
    }
    return "ok";
})()
"#,
            true,
            false,
        )
        .unwrap();
    assert_eq!(result["value"], "ok");
}
