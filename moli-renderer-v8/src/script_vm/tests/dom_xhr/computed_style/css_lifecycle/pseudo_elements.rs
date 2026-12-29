use super::*;

#[test]
fn generated_boxes_have_distinct_css_effects_and_lifetimes() {
    let mut vm = new_parsed_test_vm(
        "https://animation.test/generated",
        r#"<!doctype html><style>
          @keyframes fade { from {opacity:0} to {opacity:1} }
          #box, #box::before, #box::after { animation:fade 1s linear both paused }
          #box::before, #box::after { content:"x" }
          #box.hidden::before { content:none }
        </style><div id=box><i id=child></i></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm.eval(r#"JSON.stringify((() => {
        const first = box.getAnimations({subtree:true});
        const [host,before,after] = first;
        host.currentTime = 1000;
        before.currentTime = 250;
        after.currentTime = 750;
        const values = [null, '::before', '::after'].map(p => getComputedStyle(box, p).opacity);
        getComputedStyle(child).opacity;
        const same = document.getAnimations()[1] === before;
        box.className = 'hidden';
        const removed = document.getAnimations();
        box.className = '';
        const fresh = document.getAnimations();
        return [box.getAnimations().length, first.map(a => [a.effect.target === box, a.effect.pseudoElement]),
                values, same, removed.length, before.playState, removed[1] === after,
                fresh.length, fresh[1] !== before, fresh[2] === after];
    })())"#).unwrap();
    assert_eq!(
        result,
        r#"[1,[[true,null],[true,"::before"],[true,"::after"]],["1","0.25","0.75"],true,2,"idle",true,3,true,true]"#
    );
}

#[test]
fn script_effects_can_retarget_generated_boxes_without_modifying_the_host() {
    let mut vm = new_parsed_test_vm(
        "https://animation.test/script-pseudo",
        r#"<!doctype html><style>#box::before,#box::after{content:"x";opacity:.8}</style><div id=box></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm.eval(r#"JSON.stringify((() => {
        const a = box.animate([{opacity:0},{opacity:1}], {duration:1000,fill:'both',pseudoElement:':before'});
        a.pause();
        a.currentTime = 250;
        const values = () => [a.effect.pseudoElement,
            ...[null,'::before','::after'].map(p => getComputedStyle(box,p).opacity),
            box.getAnimations().length, document.getAnimations()[0] === a];
        const out = [values(), new KeyframeEffect(a.effect).pseudoElement];
        a.effect.pseudoElement = '::after';
        out.push(values());
        try { a.commitStyles() } catch (e) { out.push(e.name) }
        try { a.effect.pseudoElement = 'invalid' } catch (e) { out.push(e.name) }
        out.push(a.effect.pseudoElement);
        a.effect.pseudoElement = null;
        out.push(values());
        return out;
    })())"#).unwrap();
    assert_eq!(
        result,
        r#"[["::before","1","0.25","0.8",0,true],"::before",["::after","1","0.8","0.25",0,true],"NoModificationAllowedError","SyntaxError","::after",[null,"0.25","0.8","0.8",1,true]]"#
    );
}

#[test]
fn effect_pseudo_selectors_decode_identifiers_and_reject_extra_tokens() {
    let mut vm = new_parsed_test_vm(
        "https://animation.test/functional-pseudo",
        "<!doctype html><div id=box></div>",
    );
    let result = vm
        .eval(
            r#"(() => {
        const effect = new KeyframeEffect(box, [], { pseudoElement: '::HIGHLIGHT(abc)' });
        const out = [effect.pseudoElement];
        try { effect.pseudoElement = '::highlight(Abc other)' } catch (e) { out.push(e.name) }
        out.push(effect.pseudoElement);
        return out.join('|');
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "::highlight(abc)|SyntaxError|::highlight(abc)");
}

#[tokio::test]
async fn pseudo_transitions_use_their_own_before_style_and_event_source() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation.test/transition-pseudo",
        r#"<!doctype html><style>
        #box::before, #box::after {content:"x";opacity:0;transition:opacity 1s linear}
        #box.run::before {opacity:1}
        #box.hide::before {display:none}
        </style><div id=box></div>"#,
        &loader,
    );
    assert_eq!(vm.eval(r#"
        globalThis.log = [];
        for (const type of ['transitionrun','transitionstart','transitioncancel']) {
            document.addEventListener(type, e => {
                if (e.target === box && e.propertyName === 'opacity') log.push(e.type + e.pseudoElement);
            });
        }
        getComputedStyle(box,'::before').opacity;
        box.className = 'run';
        globalThis.motion = document.getAnimations()[0];
        motion.pause();
        motion.currentTime = 500;
        JSON.stringify([motion.effect.pseudoElement, ...['::before','::after',null].map(p => getComputedStyle(box,p).opacity)])
    "#).unwrap(),r#"["::before","0.5","0","1"]"#);
    wait_for_css_events(
        &mut vm,
        &loader,
        "log.join(',')",
        "transitionrun::before,transitionstart::before",
    )
    .await;
    vm.eval("box.className = 'hide'").unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "log.join(',')",
        "transitionrun::before,transitionstart::before,transitioncancel::before",
    )
    .await;
    assert_eq!(vm.eval("document.getAnimations().length").unwrap(), "0");
}

#[tokio::test]
async fn pseudo_animation_events_bubble_from_the_originating_element() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://animation.test/animation-pseudo",
        r#"<!doctype html><style>
        @keyframes fade { to {opacity:.15} }
        #box.play::after { content:"";animation:fade 40ms linear forwards }
        </style><div id=box></div>"#,
        &loader,
    );
    vm.eval(
        r#"
        globalThis.log = [];
        for (const type of ['animationstart','animationend']) {
            document.addEventListener(type, e => {
                if (e.target === box && e.animationName === 'fade')
                    log.push([e.type,e.pseudoElement,Math.round(e.elapsedTime*1000)].join('/'));
            });
        }
        box.className='play';
    "#,
    )
    .unwrap();
    wait_for_css_events(
        &mut vm,
        &loader,
        "log.join(',')",
        "animationstart/::after/0,animationend/::after/40",
    )
    .await;
    assert_eq!(
        vm.eval("getComputedStyle(box,'::after').opacity").unwrap(),
        "0.15"
    );
}

#[test]
fn lazy_marker_effects_precede_before_and_after_and_cancel_independently() {
    let mut vm = new_parsed_test_vm(
        "https://animation.test/marker-pseudo",
        r#"<!doctype html><style>
          @keyframes tint {from{color:black}to{color:rgb(200,40,60)}}
          #box{display:list-item}
          #box::before,#box::marker,#box::after{content:"X";animation:tint 1s linear both paused}
          #box.hide::marker{content:none}
        </style><div id=box></div>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Lazy);
    let result = vm
        .eval(
            r#"JSON.stringify((() => {
        const [marker,before,after] = box.getAnimations({subtree:true});
        marker.currentTime = 500;
        before.currentTime = 0;
        after.currentTime = 1000;
        const colors = ['::marker','::before','::after'].map(p => getComputedStyle(box,p).color);
        const order = document.getAnimations().map(a => a.effect.pseudoElement);
        box.className = 'hide';
        return [colors,order,document.getAnimations().length,marker.playState];
    })())"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"[["rgb(100, 20, 30)","rgb(0, 0, 0)","rgb(200, 40, 60)"],["::marker","::before","::after"],2,"idle"]"#
    );
}
