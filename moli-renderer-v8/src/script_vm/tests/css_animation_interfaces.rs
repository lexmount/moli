use super::*;

#[test]
fn css_animation_interfaces_use_native_cross_realm_receivers_and_dictionary_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        "(() => {{const probe={};const realms=[globalThis,child.contentWindow];globalThis.checks=[];for(let a=0;a<2;a++)for(let b=0;b<2;b++)checks.push(...probe(realms[a],realms[b],a+'-'+b));return JSON.stringify(checks.filter(row=>!row.passed));}})()",
        include_str!("css_animation_interfaces.js")
    );
    assert_eq!(vm.eval(&source).unwrap(), "[]");
    assert_eq!(vm.eval("checks.length").unwrap(), "348");
}

#[test]
fn css_animation_interfaces_read_decoded_names_from_the_current_native_cascade() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    assert_eq!(vm.eval(r#"
(() => {
  const assert = (ok, message) => {if (!ok) throw Error(message);};
  const style = document.createElement('style');
  style.textContent = `
    @keyframes xyz { to {left:100px} }
    @keyframes ABC {}
    @keyframes "comma,name" {}
    @keyframes "none" {}
    @media not all { @keyframes unavailable {} }
    @media all { @keyframes available {} }
    @supports (display: block) { @keyframes supported {} }
    @supports (definitely-unknown-property: value) { @keyframes unsupported {} }
  `;
  document.head.appendChild(style);
  const item = document.createElement('div'); document.body.appendChild(item);
  for (const [value, expected] of [
    ['xyz 100s','xyz'], ['x\\yz 100s','xyz'], ['x\\79 z 100s','xyz'],
    ['ABC 100s','ABC'], ['"comma,name" 100s','comma,name'], ['"none" 100s','none'],
    ['available 100s','available'], ['supported 100s','supported']
  ]) {
    item.style.animation = value;
    const result = item.getAnimations();
    assert(result.length===1 && result[0] instanceof CSSAnimation && result[0].animationName===expected, value);
  }
  for (const value of ['abc 100s','unavailable 100s','unsupported 100s','missing 100s','none']) {
    item.style.animation=value; assert(item.getAnimations().length===0,value+' has no active keyframes');
  }
  item.style.animation='xyz 100s'; item.style.display='none';
  assert(item.getAnimations().length===0,'display:none');
  item.style.display='block'; assert(item.getAnimations().length===1,'display restored');
  item.remove(); assert(item.getAnimations().length===0,'detached target');
  return 'passed';
})()
"#).unwrap(), "passed");
}

#[test]
fn css_animation_interfaces_keep_identity_and_match_duplicate_names_from_the_end() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    assert_eq!(vm.eval(r#"
(() => {
  const assert = (ok, message) => {if (!ok) throw Error(message);};
  document.head.appendChild(document.createElement('style')).textContent='@keyframes first {} @keyframes second {}';
  const item=document.createElement('div');document.body.appendChild(item);
  item.style.animation='first 100s, second 100s';
  const [first,second]=item.getAnimations();first.id='saved';
  assert(item.getAnimations()[0]===first && item.getAnimations()[1]===second,'stable identity');
  item.style.animation='second 100s, first 100s';
  assert(item.getAnimations()[0]===second && item.getAnimations()[1]===first && first.id==='saved','reordered identity');
  item.style.animation='first 100s, first 100s';
  const pair=item.getAnimations();assert(pair.length===2 && pair[0]!==first && pair[1]===first,'new duplicate prepended');
  item.style.animation='first 100s';
  assert(item.getAnimations()[0]===first,'rightmost duplicate retained');
  item.style.animation='second 100s';const replacement=item.getAnimations()[0];
  assert(first.animationName==='first' && replacement.animationName==='second','original name retained');
  item.style.animation='none';assert(item.getAnimations().length===0,'remove animation');
  item.style.animation='second 100s';assert(item.getAnimations()[0]!==replacement,'new object after removal');
  return 'passed';
})()
"#).unwrap(), "passed");
}

#[test]
fn animation_queries_exclude_irrelevant_effects_without_losing_css_identity() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let observations = vm
        .eval(
            r#"
(() => {
  document.head.appendChild(document.createElement('style')).textContent = '@keyframes fade {}';
  const target = document.body.appendChild(document.createElement('div'));
  target.style.animation = 'fade 100s';
  const css = target.getAnimations()[0];
  const listedByBoth = animation => [
    target.getAnimations().includes(animation), document.getAnimations().includes(animation)
  ];

  css.finish();
  const finishedWithoutFill = listedByBoth(css);
  css.effect.updateTiming({ fill: 'forwards' });
  const finishedWithFill = listedByBoth(css);
  css.cancel();
  const canceled = listedByBoth(css);
  css.play();
  const replayed = listedByBoth(css);

  const script = target.animate(null, { duration: 100000, delay: 100000 });
  const beforeDelay = listedByBoth(script);
  script.playbackRate = 0;
  const zeroRate = listedByBoth(script);
  script.effect.updateTiming({ fill: 'backwards' });
  const backwardsFill = listedByBoth(script);
  return JSON.stringify([
    finishedWithoutFill, finishedWithFill, canceled, replayed, beforeDelay, zeroRate, backwardsFill
  ]);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        observations,
        "[[false,false],[true,true],[false,false],[true,true],[true,true],[false,false],[true,true]]"
    );
}

#[test]
fn element_animation_subtree_query_uses_dom_descendants_and_composite_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const expect = (actual, expected, label) => {
    if (actual.length !== expected.length || actual.some((item, i) => item !== expected[i])) {
      throw Error(label);
    }
  };
  document.head.appendChild(document.createElement('style')).textContent = '@keyframes fade {}';
  const root = document.body.appendChild(document.createElement('div'));
  const first = root.appendChild(document.createElement('div'));
  const last = root.appendChild(document.createElement('div'));
  const shadow = first.attachShadow({ mode: 'open' });
  const shadowChild = shadow.appendChild(document.createElement('div'));
  const shadowAnimation = shadowChild.animate(null, 100000);
  const lastScript = last.animate(null, 100000);
  const firstScript = first.animate(null, 100000);
  root.style.animation = first.style.animation = 'fade 100s paused';
  const [rootCss] = root.getAnimations();
  const [firstCss] = first.getAnimations();

  expect(root.getAnimations(null), [rootCss], 'null uses the default dictionary');
  expect(root.getAnimations({ subtree: false }), [rootCss], 'false excludes descendants');
  expect(root.getAnimations({ subtree: true }), [rootCss, firstCss, lastScript, firstScript],
    'CSS order, then script creation order, within the light tree');
  expect(shadow.getAnimations(), [shadowAnimation], 'the shadow root has its own animations');

  rootCss.effect.target = last;
  expect(root.getAnimations(), [], 'the CSS owner no longer has the effect');
  expect(root.getAnimations({ subtree: true }), [rootCss, firstCss, lastScript, firstScript],
    'retargeted CSS animation keeps its owning element order');
  firstCss.effect.target = root;
  first.style.animation = 'none';
  expect(root.getAnimations({ subtree: true }), [rootCss, lastScript, firstScript],
    'CSS ownership is synchronized before collecting effects');

  let reads = 0;
  let added;
  const fromGetter = root.getAnimations({ get subtree() {
    reads++;
    added = root.appendChild(document.createElement('div')).animate(null, 100000);
    return 1;
  } });
  expect(fromGetter, [rootCss, lastScript, firstScript, added], 'options convert before collection');
  if (reads !== 1) throw Error('subtree property read more than once');
  try {
    root.getAnimations(1);
    throw Error('non-dictionary accepted');
  } catch (error) {
    if (!(error instanceof TypeError)) throw error;
  }
  return 'passed';
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "passed");
}

#[test]
fn scripted_pseudo_element_animations_keep_separate_effect_targets() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let observations = vm
        .eval(
            r#"
(() => {
  const style = document.head.appendChild(document.createElement('style'));
  style.textContent = `
    .target { margin-left: 3px; }
    .target::before { margin-left: 6px; }
    .target::after { margin-left: 9px !important; }
  `;
  const target = document.body.appendChild(document.createElement('div'));
  target.className = 'target';
  const element = target.animate(null, 100000);
  const effect = new KeyframeEffect(target, { marginLeft: ['0px', '100px'] },
                                    { duration: 100000, pseudoElement: ':BEFORE' });
  const copy = new KeyframeEffect(effect);
  const animation = new Animation(copy, document.timeline);
  animation.play();
  animation.currentTime = 50000;

  const before = getComputedStyle(target, '::before');
  const first = [
    effect.pseudoElement, copy.pseudoElement, copy.target === target,
    before.marginLeft, getComputedStyle(target).marginLeft,
    target.getAnimations().map(anim => anim === element),
    target.getAnimations({ pseudoElement: ':before' })[0] === animation,
    target.getAnimations({ subtree: true })[1] === animation
  ];
  let invalid;
  try { copy.pseudoElement = 'div::after'; } catch (error) { invalid = error.name; }
  const afterInvalid = copy.pseudoElement;
  copy.pseudoElement = '::AFTER';
  const second = [
    invalid, afterInvalid, before.marginLeft,
    getComputedStyle(target, '::after').marginLeft,
    target.getAnimations({ pseudoElement: '::before' }).length,
    target.getAnimations({ pseudoElement: '::after', subtree: true })[0] === animation
  ];
  copy.pseudoElement = null;
  return JSON.stringify([first, second, getComputedStyle(target).marginLeft]);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        observations,
        r#"[["::before","::before",true,"50px","3px",[true],true,true],["SyntaxError","::before","6px","9px",0,true],"50px"]"#
    );
}

#[test]
fn stylesheet_pseudo_animations_keep_identity_and_samples_per_owning_pseudo() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let observations = vm
        .eval(
            r#"
(() => {
  document.head.appendChild(document.createElement('style')).textContent = `
    @keyframes move {
      from { margin-left: 0px; }
      to { margin-left: 100px; }
    }
    #target { display: list-item; animation: move 100s linear paused; }
    #target::marker, #target::before, #target::after {
      content: "";
      animation: move 100s linear paused;
    }
    #target.hide::before { content: none; }
  `;
  const target = document.body.appendChild(document.createElement('div'));
  target.id = 'target';
  const read = () => target.getAnimations({ subtree: true });
  const initial = read();
  const [element, marker, before, after] = initial;
  const selectors = initial.map(animation => animation.effect.pseudoElement);
  const unique = new Set(initial).size;
  before.currentTime = 50000;
  element.currentTime = 75000;
  after.currentTime = 25000;
  const samples = [
    getComputedStyle(target).marginLeft,
    getComputedStyle(target, '::before').marginLeft,
    getComputedStyle(target, '::after').marginLeft,
  ];
  target.className = 'hide';
  const hidden = read();
  const canceled = before.playState;
  target.className = '';
  const restored = read();
  return JSON.stringify([
    selectors, unique, samples,
    hidden.length === 3 && hidden[0] === element && hidden[1] === marker && hidden[2] === after,
    canceled, restored[2] !== before && restored[2].effect.pseudoElement === '::before',
    restored[0] === element && restored[1] === marker && restored[3] === after,
  ]);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        observations,
        r#"[[null,"::marker","::before","::after"],4,["75px","50px","25px"],true,"idle",true,true]"#
    );
}

#[test]
fn css_animation_set_keyframes_respects_pending_cancellation() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let opacity = vm
        .eval(
            r#"
(() => {
  const style = document.head.appendChild(document.createElement('style'));
  style.textContent = '@keyframes fade { from { opacity: 0; } to { opacity: 1; } }';
  const item = document.body.appendChild(document.createElement('div'));
  item.style.animation = 'fade 100s linear paused';
  const animation = item.getAnimations()[0];
  const effect = animation.effect;
  animation.currentTime = 50000;
  item.style.animationName = 'none';
  effect.setKeyframes({ opacity: [0.4, 0.4] });
  return getComputedStyle(item).opacity;
})()
"#,
        )
        .unwrap();
    assert_eq!(opacity, "1");
}

#[test]
fn css_animation_cancels_and_restarts_under_a_display_none_ancestor() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let state = vm
        .eval(
            r#"
(() => {
  const stylesheet = document.head.appendChild(document.createElement('style'));
  stylesheet.textContent = '@keyframes fade { from { opacity: 0.4; } to { opacity: 0.8; } }';
  const parent = document.body.appendChild(document.createElement('div'));
  const child = parent.appendChild(document.createElement('div'));
  child.style.cssText = 'opacity: 0.2; animation: fade 100s linear paused';

  const animation = child.getAnimations()[0];
  const {effect} = animation;
  animation.currentTime = 50000;
  const before = Number(getComputedStyle(child).opacity);
  parent.style.display = 'none';
  const after = Number(getComputedStyle(child).opacity);
  const playback = animation.playState;
  const remaining = child.getAnimations().length;
  const lastKeyframe = effect.getKeyframes().at(-1).opacity;
  parent.style.display = 'contents';
  const replacement = child.getAnimations()[0];

  return [Math.abs(before - 0.6) < 1e-6, before !== after, playback, remaining,
          lastKeyframe, replacement instanceof CSSAnimation && replacement !== animation].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(state, "true|true|idle|0|0.8|true");
}

#[test]
fn css_animation_disassociation_preserves_last_observed_keyframes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let snapshot = vm
        .eval(
            r#"
(() => {
  const style = document.head.appendChild(document.createElement('style'));
  style.textContent = '@keyframes fade { to { opacity: 0.8; } }';
  const item = document.body.appendChild(document.createElement('div'));
  item.style.cssText = 'opacity: 0.2; animation: fade 100s linear paused';
  const animation = item.getAnimations()[0];
  const effect = animation.effect;

  animation.currentTime = 50000;
  const initialOpacity = getComputedStyle(item).opacity;
  style.sheet.cssRules[0].cssRules[0].style.opacity = '0.6';
  const observedOpacity = getComputedStyle(item).opacity;
  style.sheet.deleteRule(0);

  const frames = effect.getKeyframes().map(frame => frame.opacity);
  const state = animation.playState;
  animation.currentTime = 50000;
  return [initialOpacity, observedOpacity, state, ...frames, getComputedStyle(item).opacity].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(snapshot, "0.5|0.4|idle|0.2|0.6|0.4");
}

#[test]
fn css_animation_interfaces_resolve_shadow_keyframes_without_document_name_leaks() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    assert_eq!(vm.eval(r#"
(() => {
  const assert=(ok,message)=>{if(!ok)throw Error(message);};
  const host=document.createElement('div');document.body.appendChild(host);
  const root=host.attachShadow({mode:'open'});
  const style=document.createElement('style');style.textContent='@keyframes shadowOnly {}';root.appendChild(style);
  const inner=document.createElement('span');root.appendChild(inner);inner.style.animation='shadowOnly 100s';
  const outer=document.createElement('span');document.body.appendChild(outer);outer.style.animation='shadowOnly 100s';
  assert(inner.getAnimations().length===1 && inner.getAnimations()[0].animationName==='shadowOnly','shadow keyframes');
  assert(outer.getAnimations().length===0,'keyframes do not escape shadow scope');
  style.sheet.cssRules[0].name='renamed';
  assert(inner.getAnimations().length===0,'CSSOM rename removes old match');
  inner.style.animationName='renamed';assert(inner.getAnimations()[0].animationName==='renamed','CSSOM rename creates new match');
  return 'passed';
})()
"#).unwrap(), "passed");
}

#[test]
fn css_animation_interfaces_factories_keep_intrinsics_after_public_constructor_overrides() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    assert_eq!(vm.eval(r#"
(() => {
  const css=CSSAnimation, effect=KeyframeEffect, base=Animation;
  const descriptors=['CSSAnimation','KeyframeEffect','Animation'].map(name=>[name,Object.getOwnPropertyDescriptor(globalThis,name)]);
  let calls=0;
  try {
    for(const [name] of descriptors)Object.defineProperty(globalThis,name,{configurable:true,get(){calls++;throw Error(name);}});
    document.head.appendChild(document.createElement('style')).textContent='@keyframes intact {}';
    const item=document.createElement('div');document.body.appendChild(item);item.style.animation='intact 100s';
    const animation=item.getAnimations()[0];
    return animation instanceof css && animation instanceof base && animation.effect instanceof effect && animation.animationName==='intact' && calls===0;
  } finally {for(const [name,descriptor] of descriptors)Object.defineProperty(globalThis,name,descriptor);}
})()
"#).unwrap(), "true");
}

#[test]
fn css_animation_interfaces_accept_registered_native_proxies_without_author_proxy_traps() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    vm.eval("document.head.appendChild(document.createElement('style')).textContent='@keyframes nativeProxy {}';globalThis.item=document.createElement('div');document.body.appendChild(item);item.style.animation='nativeProxy 100s';globalThis.animation=item.getAnimations()[0];").unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        for (name, proxy_name) in [("animation", "animationProxy"), ("item", "itemProxy")] {
            let key = crate::util::v8str(scope, name);
            let target =
                v8::Local::<v8::Object>::try_from(global.get(scope, key.into()).unwrap()).unwrap();
            let handler = crate::util::new_null_prototype_object(scope);
            let proxy = v8::Proxy::new(scope, target, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
            let key = crate::util::v8str(scope, proxy_name);
            global.create_data_property(scope, key.into(), proxy.into());
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"
(() => {
  const getter=Object.getOwnPropertyDescriptor(CSSAnimation.prototype,'animationName').get;
  if(getter.call(animationProxy)!=='nativeProxy' || Element.prototype.getAnimations.call(itemProxy)[0]!==animation)throw Error('native proxy');
  const event=new AnimationEvent('test',{animation:animationProxy});if(event.animation!==animationProxy)throw Error('argument identity');
  let conversions=0,traps=0,error;
  try {new AnimationEvent('test',{animation:new Proxy(animationProxy,{get(){traps++;},getPrototypeOf(){traps++;}}),get animationName(){conversions++;return '';}});}catch(caught){error=caught;}
  return error instanceof TypeError && conversions===0 && traps===0;
})()
"#).unwrap(), "true");
}

#[tokio::test]
async fn css_animation_interfaces_native_start_events_share_the_get_animations_objects() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://css-animation.test/",
        "<html><head></head><body></body></html>",
        &loader,
    );
    vm.eval(r#"
      document.head.appendChild(document.createElement('style')).textContent='@keyframes first {to {left:100px}} @keyframes second {to {left:200px}}';
      globalThis.item=document.createElement('div');document.body.appendChild(item);item.style.animation='first 100s,second 100s';
      globalThis.animations=item.getAnimations();globalThis.events=[];
      item.addEventListener('animationstart',event=>events.push(event));
      globalThis.legacyStarts=[];
      window.onwebkitanimationstart=event=>legacyStarts.push([event,event.type]);
      globalThis.animationEventCtor=AnimationEvent;globalThis.nativeGetterReads=0;
      Object.defineProperty(globalThis,'AnimationEvent',{configurable:true,get(){nativeGetterReads++;throw Error('public constructor');}});
      Object.defineProperty(Object.prototype,'animation',{configurable:true,get(){nativeGetterReads++;throw Error('prototype');}});
    "#).unwrap();
    assert!(!vm.has_ready_timeout());
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval(r#"
(() => {
  delete Object.prototype.animation;Object.defineProperty(globalThis,'AnimationEvent',{configurable:true,writable:true,value:animationEventCtor});
  const facts=events.map((event,index)=>({instance:event instanceof AnimationEvent,trusted:event.isTrusted,bubbles:event.bubbles,cancelable:event.cancelable,composed:event.composed,identity:event.animation===animations[index],name:event.animationName,expectedName:animations[index]?.animationName,pseudoElement:event.pseudoElement}));
  const passed=events.length===2 && events.every((event,index)=>event instanceof AnimationEvent && event.isTrusted && event.bubbles && !event.cancelable && !event.composed && event.animation===animations[index] && event.animationName===animations[index].animationName && event.pseudoElement==='') && nativeGetterReads===0;
  if(!passed)throw Error(JSON.stringify({length:events.length,facts,nativeGetterReads}));
  if (legacyStarts.length !== events.length || legacyStarts.some(([event, type], index) =>
      event !== events[index] || type !== 'webkitAnimationStart' || event.type !== 'animationstart')) {
    throw Error('Expected one start per animation and its original type after dispatch');
  }
  return true;
})()
"#).unwrap(), "true");
}

#[test]
fn css_animation_interfaces_transition_payload_uses_a_native_typed_association() {
    use moli_webapi_declare::WebApiObject;
    #[derive(WebApiObject)]
    #[webapi(interface = crate::web_api_interfaces::CSSTransition, require_prototype)]
    struct NativeTransitionForTest {
        #[webapi(slot = "__moliCssTransitionProperty")]
        property: &'static str,
    }
    // Exercise the typed binding independently of the pending CSS transition
    // producer. This does not claim that style changes create transitions yet.
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let transition = NativeTransitionForTest::new("left").bind(scope).unwrap();
        let global = scope.get_current_context().global(scope);
        let key = crate::util::v8str(scope, "transition");
        global.create_data_property(scope, key.into(), transition.into());
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"
(() => {
  const assert=(ok,message)=>{if(!ok)throw Error(message);};
  document.body.innerHTML='<iframe id=frame></iframe>';const other=frame.contentWindow;
  assert(transition instanceof CSSTransition && transition instanceof Animation,'native inheritance');
  assert(Object.getOwnPropertyDescriptor(other.CSSTransition.prototype,'transitionProperty').get.call(transition)==='left','cross realm property');
  const event=new other.TransitionEvent('test',{animation:transition});
  assert(event.animation===transition && event instanceof other.TransitionEvent,'native association');
  let laterReads=0,error;
  try{new other.AnimationEvent('test',{animation:transition,get animationName(){laterReads++;return 'wrong';}});}catch(caught){error=caught;}
  assert(error instanceof other.TypeError && !(error instanceof TypeError) && laterReads===0,'wrong CSS animation interface');
  return 'passed';
})()
"#).unwrap(), "passed");
}

#[test]
fn css_transition_observes_document_styles_before_complete_callbacks() {
    for html in [
        "<!doctype html><style>@media all { #target { opacity: 0; transition: opacity 100s } }</style><div id=target></div>",
        "<!doctype html><div id=target style='opacity: 0; transition: opacity 100s'></div>",
    ] {
        let mut vm = new_parsed_test_vm("https://css-transition.test/", html);
        vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
            .unwrap();
        let result = vm
            .eval(
                r#"
(() => {
  const target = document.querySelector('#target');
  target.style.opacity = '1';
  const transition = target.getAnimations()[0];
  return transition instanceof CSSTransition && transition.transitionProperty === 'opacity';
})()
"#,
            )
            .unwrap();
        assert_eq!(result, "true", "{html}");
    }
}

#[test]
fn css_transition_survives_atomic_move_and_cancels_on_subtree_reinsertion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const source = document.body.appendChild(document.createElement('div'));
  const destination = document.body.appendChild(document.createElement('div'));
  const host = source.appendChild(document.createElement('div'));
  const shadow = host.attachShadow({ mode: 'open' });
  const target = shadow.appendChild(document.createElement('div'));
  target.style.cssText = 'opacity: 0; transition: opacity 100s';
  getComputedStyle(target).opacity;
  target.style.opacity = '1';
  const transition = target.getAnimations()[0];

  destination.moveBefore(host, null);
  const kept = transition instanceof CSSTransition && target.getAnimations()[0] === transition;

  source.append(host);
  return [kept, target.getAnimations().length, transition.playState,
          getComputedStyle(target).opacity].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|0|idle|1");
}

#[tokio::test]
async fn css_animation_interfaces_native_start_elapsed_time_uses_css_delay_and_active_duration() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://css-animation.test/",
        "<html><head></head><body></body></html>",
        &loader,
    );
    vm.eval(r#"
      document.head.appendChild(document.createElement('style')).textContent='@keyframes start {to {left:100px}}';
      globalThis.item=document.createElement('div');document.body.appendChild(item);
      item.style.animation='start 100s -0.5s,start 1s -3s 2 forwards,start 100s 2s';
      globalThis.elapsed=[];item.addEventListener('animationstart',event=>elapsed.push(event.elapsedTime));
    "#).unwrap();
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(vm.eval("JSON.stringify(elapsed)").unwrap(), "[0.5,2]");
    vm.eval("item.getAnimations()[2].currentTime = 2000")
        .unwrap();
    assert!(
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap()
    );
    assert_eq!(vm.eval("JSON.stringify(elapsed)").unwrap(), "[0.5,2,0]");
}

#[tokio::test]
async fn css_animation_interfaces_seek_dispatches_phase_boundaries() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://css-animation.test/",
        "<style>@keyframes move {} div { animation: move 1s 2s 2.5 paused; }</style><div></div>",
        &loader,
    );
    vm.eval(r#"
      const item = document.querySelector('div');
      globalThis.animation = item.getAnimations()[0];
      globalThis.boundaries = [];
      for (const type of ['animationstart', 'animationiteration', 'animationend']) {
        item.addEventListener(type, event => {
          boundaries.push([event.type, event.elapsedTime, event.animation === animation, event.isTrusted]);
        });
      }
    "#).unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("JSON.stringify(boundaries)").unwrap(), "[]");
    for time in [2000, 4100, 4500, 100] {
        vm.eval(&format!("animation.currentTime = {time}")).unwrap();
        assert!(
            vm.run_one_rendering_update_executor_turn(&loader)
                .await
                .unwrap()
        );
    }
    assert_eq!(
        vm.eval("JSON.stringify(boundaries)").unwrap(),
        r#"[["animationstart",0,true,true],["animationiteration",2,true,true],["animationend",2.5,true,true],["animationstart",2.5,true,true],["animationend",0,true,true]]"#
    );
}
#[tokio::test]
async fn css_animation_events_follow_cancellation_and_effect_removal() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://css-animation.test/",
        r#"<!doctype html><style>
            @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
            div { animation: fade 1s linear both paused; }
        </style><div style="opacity: 0.4; background-image: url(paper.png)"></div>"#,
        &loader,
    );
    vm.eval(
        r#"
        const item = document.querySelector('div');
        const animation = item.getAnimations()[0];
        const backgroundImage = item.style.backgroundImage;
        const events = [];
        for (const type of ['animationstart', 'animationcancel', 'animationend']) {
            item.addEventListener(type, event => events.push([event.type, event.elapsedTime]));
        }
        "#,
    )
    .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    vm.eval(
        r#"
        animation.currentTime = 250;
        animation.cancel();
        animation.play();
        animation.currentTime = 100;
        animation.pause();
        "#,
    )
    .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["animationstart",0],["animationcancel",0.25],["animationstart",0]]"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            const activeOpacity = getComputedStyle(item).opacity;
            animation.effect = null;
            JSON.stringify([
                activeOpacity,
                getComputedStyle(item).opacity,
                item.style.backgroundImage === backgroundImage,
            ]);
            "#,
        )
        .unwrap(),
        r#"["0.1","0.4",true]"#,
    );
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    vm.eval("animation.cancel()").unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["animationstart",0],["animationcancel",0.25],["animationstart",0],["animationend",0]]"#,
    );
}

#[test]
fn css_animation_composition_tracks_style_and_script_on_the_original_effect() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let values = vm
        .eval(
            r#"
(() => {
  const style = document.head.appendChild(document.createElement('style'));
  style.textContent = '@keyframes shift { from, to { left: 50px; } }';
  const item = document.body.appendChild(document.createElement('div'));
  item.style.cssText = 'animation: shift 100s paused; animation-composition: add; left: 10px';
  const animation = item.getAnimations()[0];
  const effect = animation.effect;
  animation.currentTime = 50000;
  const read = () => [effect.composite, getComputedStyle(item).left].join(' ');
  const results = [read()];
  effect.composite = 'replace';
  results.push(read());
  item.style.animationDuration = '200s';
  results.push(read());
  item.style.animationComposition = 'accumulate';
  results.push(read());
  return results.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(values, "add 60px|replace 50px|replace 50px|accumulate 60px");
}

#[test]
fn css_animation_timeline_follows_style_until_assigned_by_script() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-animation.test/");
    let checks = vm
        .eval(
            r#"
(() => {
  const style = document.head.appendChild(document.createElement('style'));
  style.textContent = '@keyframes fade {}';
  const item = document.body.appendChild(document.createElement('div'));
  item.style.animation = 'fade 100s';
  const animation = item.getAnimations()[0];
  item.style.animationTimeline = 'none';
  const usesNoTimeline = animation.timeline === null;
  item.style.animationTimeline = 'auto';
  const usesDocumentTimeline = animation.timeline === document.timeline;
  animation.timeline = document.timeline;
  item.style.animationTimeline = 'none';
  return usesNoTimeline && usesDocumentTimeline && animation.timeline === document.timeline;
})()
"#,
        )
        .unwrap();
    assert_eq!(checks, "true");
}

#[tokio::test]
async fn css_animation_timeline_changes_refresh_animation_events() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://css-animation.test/",
        "<!doctype html><style>@keyframes fade {} div { animation: fade 100s }</style><div></div>",
        &loader,
    );
    vm.eval(
        r#"
        const item = document.querySelector('div');
        const animation = item.getAnimations()[0];
        const events = [];
        item.addEventListener('animationstart', event => events.push([event.type, event.elapsedTime]));
        item.addEventListener('animationcancel', event => events.push([event.type, event.elapsedTime]));
        "#,
    )
    .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    vm.eval("animation.currentTime = 250; animation.timeline = null;")
        .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("animation.currentTime === null").unwrap(), "true");
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["animationstart",0],["animationcancel",0.25]]"#,
    );
    vm.eval("animation.timeline = document.timeline;").unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["animationstart",0],["animationcancel",0.25],["animationstart",0]]"#,
    );
}

#[tokio::test]
async fn css_animation_playback_rate_controls_events_and_style_at_both_boundaries() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://css-animation.test/",
        r#"<!doctype html><style>
            @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
            div { animation: fade 100s linear 100s 2 paused; }
        </style><div style="opacity: 0.4"></div>"#,
        &loader,
    );
    vm.eval(
        r#"
        const item = document.querySelector('div');
        const animation = item.getAnimations()[0];
        const events = [];
        for (const type of ['animationstart', 'animationiteration', 'animationend']) {
            item.addEventListener(type, event => events.push([event.type, event.elapsedTime]));
        }
        const initialRate = animation.playbackRate;
        const firstFinish = animation.finished;
        animation.finish();
        "#,
    )
    .unwrap();
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
            const forwardEnd = getComputedStyle(item).opacity;
            animation.playbackRate = -1;
            JSON.stringify([
                initialRate, animation.playbackRate, animation.currentTime,
                animation.playState, animation.finished !== firstFinish,
                forwardEnd, getComputedStyle(item).opacity,
            ]);
            "#,
        )
        .unwrap(),
        r#"[1,-1,300000,"running",true,"0.4","1"]"#,
    );
    vm.run_one_rendering_update_executor_turn(&loader)
        .await
        .unwrap();
    for time in [199999, 100000] {
        vm.eval(&format!("animation.currentTime = {time}")).unwrap();
        vm.run_one_rendering_update_executor_turn(&loader)
            .await
            .unwrap();
    }
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["animationstart",0],["animationend",200],["animationstart",200],["animationiteration",100],["animationend",0]]"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            const backwardsStart = getComputedStyle(item).opacity;
            const heldTime = animation.currentTime;
            animation.playbackRate = 0;
            let finishError;
            try { animation.finish(); } catch (error) { finishError = error.name; }
            JSON.stringify([
                backwardsStart, animation.playbackRate, animation.currentTime === heldTime,
                animation.playState, finishError,
            ]);
            "#,
        )
        .unwrap(),
        r#"["0.4",0,true,"running","InvalidStateError"]"#,
    );
}

#[test]
fn css_animation_interfaces_sample_live_css_variables_after_a_seek() {
    let mut vm = new_parsed_test_vm(
        "https://css-animation.test/",
        r#"<!doctype html><style>
            @keyframes accent {
                from { --tone: blue; }
                to { --tone: green; }
            }
            #item {
                --tone: red;
                color: var(--tone);
                animation: accent 1s linear both paused, accent 2s linear both paused;
            }
        </style><div id="item"></div>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const item = document.getElementById('item');
            const [first, second] = item.getAnimations();
            const style = getComputedStyle(item);
            const sample = () => [style.getPropertyValue('--tone').trim(), style.color].join(' ');
            first.currentTime = 750;
            second.currentTime = 0;
            const top = sample();
            second.cancel();
            const below = sample();
            first.currentTime = 0;
            return [top, below, sample()].join('|');
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "blue rgb(0, 0, 255)|green rgb(0, 128, 0)|blue rgb(0, 0, 255)"
    );
}
