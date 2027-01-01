use super::*;

#[test]
fn css_keyframes_receivers_preserve_cached_list_prototypes_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-keyframes.test/");
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        "(() => {{const probe={};const realms=[globalThis,child.contentWindow];globalThis.cachedChecks=[];for(let a=0;a<2;a++)for(let b=0;b<2;b++)cachedChecks.push(...probe(realms[a],realms[b],a+'-'+b));return JSON.stringify(cachedChecks.filter(row=>!row.passed));}})()",
        include_str!("css_keyframes_cached_list.js")
    );
    assert_eq!(vm.eval(&source).unwrap(), "[]");
    assert_eq!(vm.eval("cachedChecks.length").unwrap(), "16");
}

#[test]
fn css_keyframes_receivers_use_native_brands_before_cross_realm_argument_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-keyframes.test/");
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        "(() => {{const probe={};const realms=[globalThis,child.contentWindow];globalThis.checks=[];for(let a=0;a<2;a++)for(let b=0;b<2;b++)checks.push(...probe(realms[a],realms[b],a+'-'+b));return JSON.stringify(checks.filter(row=>!row.passed));}})()",
        include_str!("css_keyframes_receivers.js")
    );
    assert_eq!(vm.eval(&source).unwrap(), "[]");
    assert_eq!(vm.eval("checks.length").unwrap(), "848");
}

#[test]
fn css_keyframes_members_preserve_slots_and_owner_realm_caches() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-keyframes.test/");
    vm.eval(
        r#"
      document.body.innerHTML='<iframe id=child></iframe>';
      globalThis.other=child.contentWindow;
      const sheet=new other.CSSStyleSheet();
      sheet.replaceSync('@keyframes registered {from {left:0px} to {left:100px}}');
      globalThis.keyframes=sheet.cssRules[0];
      globalThis.frame=keyframes[0];
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval(r#"
(() => {
  const assert=(value,message)=>{if(!value)throw Error(message);};
  for(const bindings of [globalThis,other]) {
    const fp=bindings.CSSKeyframesRule.prototype,kp=bindings.CSSKeyframeRule.prototype;
    const descriptor=(p,n)=>Object.getOwnPropertyDescriptor(p,n);
    assert(descriptor(fp,'name').get.call(keyframes)===keyframes.name,'native name');
    descriptor(fp,'name').set.call(keyframes,'renamed');
    assert(keyframes.name==='renamed','name slots shared');
    const rules=descriptor(fp,'cssRules').get.call(keyframes);
    assert(rules===keyframes.cssRules && rules instanceof other.CSSRuleList,'owner list realm and identity');
    assert(descriptor(fp,'length').get.call(keyframes)===2,'native length');
    fp.appendRule.call(keyframes,'75% {left:75px}');
    assert(keyframes.length===3 && fp.findRule.call(keyframes,'75%')===keyframes[2],'native append/find');
    fp.deleteRule.call(keyframes,'75%');assert(keyframes.length===2,'native delete');
    descriptor(kp,'keyText').set.call(frame,'25%');
    assert(descriptor(kp,'keyText').get.call(frame)==='25%' && frame.keyText==='25%','selector slots shared');
    const style=descriptor(kp,'style').get.call(frame);
    assert(style===frame.style && style instanceof other.CSSStyleDeclaration,'owner style realm and identity');
    descriptor(kp,'style').set.call(frame,'left:12px');
    assert(style.getPropertyValue('left')==='12px','PutForwards native mutation');
    let traps=0,conversions=0;
    for(const [p,name,kind,real] of [[fp,'name','get',keyframes],[fp,'name','set',keyframes],
      [fp,'cssRules','get',keyframes],[fp,'length','get',keyframes],
      [fp,'appendRule','value',keyframes],[fp,'deleteRule','value',keyframes],[fp,'findRule','value',keyframes],
      [kp,'keyText','get',frame],[kp,'keyText','set',frame],[kp,'style','get',frame],[kp,'style','set',frame]]) {
      const proxy=new Proxy(real,{get(){traps++;throw Error('trap');},getPrototypeOf(){traps++;throw Error('trap');}});
      let error;try {descriptor(p,name)[kind].call(proxy,{toString(){conversions++;return 'changed';}});} catch(caught){error=caught;}
      assert(error instanceof bindings.TypeError,name+' rejects a Proxy around an instance');
    }
    assert(traps===0 && conversions===0,'brand check precedes author code');
  }
  return true;
})()
"#).unwrap(), "true");
}

#[test]
fn css_keyframes_receivers_keep_live_rules_mutable_after_stylesheet_removal() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-keyframes.test/");
    assert_eq!(vm.eval(r#"
(() => {
  const assert=(value,message)=>{if(!value)throw Error(message);};
  const style=document.createElement('style');
  style.textContent='@keyframes attached {from {left:0px} to {left:100px}}';
  document.head.appendChild(style);
  const sheet=style.sheet,frames=sheet.cssRules[0],frame=frames[0],rules=frames.cssRules,declaration=frame.style;
  const name=Object.getOwnPropertyDescriptor(CSSKeyframesRule.prototype,'name');
  const keyText=Object.getOwnPropertyDescriptor(CSSKeyframeRule.prototype,'keyText');
  const putForwards=Object.getOwnPropertyDescriptor(CSSKeyframeRule.prototype,'style').set;
  name.set.call(frames,'live');keyText.set.call(frame,'20%');putForwards.call(frame,'left:5px');
  assert(sheet.cssRules[0]===frames && frames.findRule('20%')===frame && declaration.left==='5px','live native mutation');
  style.remove();sheet.deleteRule(0);
  name.set.call(frames,'detached');keyText.set.call(frame,'30%');putForwards.call(frame,'left:9px');
  frames.appendRule('75% {left:75px}');
  assert(frames.name==='detached' && frames.cssRules===rules && frames.findRule('30%')===frame,'detached keyframes identity');
  assert(frame.style===declaration && declaration.left==='9px' && frames.length===3,'detached declaration and append');
  frames.deleteRule('75%');assert(frames.length===2 && frames.findRule('75%')===null,'detached delete');
  return true;
})()
"#).unwrap(), "true");
}

#[test]
fn window_css_at_rules_keep_concrete_prototypes_and_keyframe_indices() {
    super::declarative_receivers::check_window_members(
        r#"
        const sheet = new other.CSSStyleSheet();
        sheet.replaceSync('@media all {p {color:blue}} @keyframes show {from {opacity:0} to {opacity:1}}');
        const [media, animation] = [sheet.cssRules[0], sheet.cssRules[1]];
        assert(Object.getPrototypeOf(media) === other.CSSMediaRule.prototype, "media kind");
        assert(Object.getPrototypeOf(animation) === other.CSSKeyframesRule.prototype, "animation kind");
        const proto = realm.CSSKeyframesRule.prototype;
        const length = Object.getOwnPropertyDescriptor(proto, 'length').get;
        check(realm, animation, length);
        check(realm, animation, proto.findRule);
        const first = animation[0];
        assert(first === animation.cssRules[0] && first.parentRule === animation, "keyframe identity");
        Object.setPrototypeOf(animation, null);
        assert(animation[0] === first && proto.findRule.call(animation, "from") === first, "access");
        proto.deleteRule.call(animation, "from");
        assert(length.call(animation) === 1 && animation[0] !== first && animation[1] === undefined, "delete");
        assert(!Reflect.deleteProperty(animation, "0"), "index");
        "#,
    );
}

#[test]
fn window_css_rule_base_members_keep_subtype_and_parent_identity() {
    super::declarative_receivers::check_window_members(
        r#"
        const sheet = new other.CSSStyleSheet();
        sheet.replaceSync('@media all {p { color:red }} @supports (color:blue) {}');
        const media = sheet.cssRules[0], nested = media.cssRules[0], supports = sheet.cssRules[1];
        for (const rule of [media, nested, supports]) {
            receiverChecks.getters(realm, 'CSSRule', rule, ['type','parentRule','parentStyleSheet']);
        }
        for (const grouping of [media, supports]) {
            receiverChecks.getters(realm, 'CSSGroupingRule', grouping, ['cssRules']);
            receiverChecks.getters(realm, 'CSSConditionRule', grouping, ['conditionText']);
        }
        const read = (name, key, value) =>
            Object.getOwnPropertyDescriptor(realm[name].prototype, key).get.call(value);
        Object.setPrototypeOf(media, null);
        Object.setPrototypeOf(nested, null);
        assert(read('CSSRule', 'parentRule', nested) === media, "parent");
        assert(read('CSSGroupingRule', 'cssRules', media)[0] === nested, "nested");
        assert(read('CSSRule', 'parentStyleSheet', media) === sheet, "sheet");
        "#,
    );
}

#[test]
fn window_css_at_rule_getters_require_their_declaring_interface() {
    super::declarative_receivers::check_window_members(
        r#"
        const sheet = new other.CSSStyleSheet();
        sheet.replaceSync('@media all {} @keyframes show {to {opacity:1}} @counter-style chips {system: cyclic; symbols: "x";} @layer first {}');
        for (const [i, name, key] of [
            [0, 'CSSMediaRule', 'media'],
            [1, 'CSSKeyframesRule', 'length'],
            [2, 'CSSCounterStyleRule', 'name'],
            [3, 'CSSLayerBlockRule', 'name']
        ]) {
            const rule = sheet.cssRules[i];
            const get = Object.getOwnPropertyDescriptor(realm[name].prototype, key).get;
            check(realm, rule, get);
            const expected = rule[key];
            Object.setPrototypeOf(rule, null);
            assert(get.call(rule) === expected, name + " getter");
            let error;
            try { get.call(sheet.cssRules[(i + 1) % 4]); } catch (e) { error = e; }
            assert(error instanceof realm.TypeError, name + " owner");
        }
        "#,
    );
}
