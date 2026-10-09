use super::*;

#[test]
fn css_keyframes_mutations_use_cssom_error_semantics_across_realms_and_rule_lifetimes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-keyframes.test/");
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    let source = format!(
        "(() => {{const probe={};const realms=[globalThis,child.contentWindow];globalThis.mutationChecks=[];for(let a=0;a<2;a++)for(let b=0;b<2;b++)mutationChecks.push(...probe(realms[a],realms[b],a+'-'+b));return JSON.stringify(mutationChecks.filter(row=>!row.passed));}})()",
        include_str!("css_keyframes_mutations.js")
    );
    assert_eq!(vm.eval(&source).unwrap(), "[]");
    assert_eq!(vm.eval("mutationChecks.length").unwrap(), "1068");
}

#[test]
fn css_keyframes_mutations_preserve_intrinsic_exception_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-keyframes.test/");
    vm.eval(r#"
      document.body.innerHTML='<iframe id=child></iframe>';
      globalThis.other=child.contentWindow;
      const sheet=new other.CSSStyleSheet();sheet.replaceSync('@keyframes native {from {left:0px}}');
      globalThis.keyframes=sheet.cssRules[0];globalThis.frame=keyframes[0];
    "#).unwrap();
    assert_eq!(vm.eval(r#"
(() => {
  const assert=(value,message)=>{if(!value)throw Error(message);};
  const realms=[globalThis,other],exceptions=realms.map(realm=>realm.DOMException);
  const descriptors=realms.map(realm=>Object.getOwnPropertyDescriptor(realm,'DOMException'));
  let constructorReads=0;
  try {
    for(const realm of realms)Object.defineProperty(realm,'DOMException',{configurable:true,get(){constructorReads++;throw Error('public constructor');}});
    for(let index=0;index<realms.length;index++) {
      const realm=realms[index],setter=Object.getOwnPropertyDescriptor(realm.CSSKeyframeRule.prototype,'keyText').set;
      for(const supplied of [true,false]) {
        let error;try{if(supplied)setter.call(frame,'body');else setter.call(frame);}catch(caught){error=caught;}
        assert(error instanceof exceptions[index] && !(error instanceof exceptions[1-index]) && error.name==='SyntaxError' && error.code===12,'native SyntaxError uses callee intrinsic');
      }
      assert(frame.keyText==='0%' && keyframes[0]===frame,'invalid setter preserves backing rule');
      assert(realm.CSSKeyframesRule.prototype.appendRule.call(keyframes,'body {}')===undefined && keyframes.length===1,'invalid native append ignored');
      setter.call(frame,'50%');assert(frame.keyText==='50%','valid native selector update');
      realm.CSSKeyframesRule.prototype.appendRule.call(keyframes,'to {left:100px}');
      assert(keyframes.length===2 && keyframes[1].keyText==='100%','valid native append');
      realm.CSSKeyframesRule.prototype.deleteRule.call(keyframes,'to');setter.call(frame,'from');
    }
    return constructorReads===0;
  } finally {for(let index=0;index<realms.length;index++)Object.defineProperty(realms[index],'DOMException',descriptors[index]);}
})()
"#).unwrap(), "true");
}

#[test]
fn css_keyframes_mutations_invalid_input_preserves_native_cascade_and_rule_identity() {
    let mut vm = new_storage_page_task_executor_test_vm("https://css-keyframes.test/");
    vm.eval(r#"
      const style=document.createElement('style');style.textContent='@keyframes stable {from {left:0px} to {left:100px}}';document.head.appendChild(style);
      globalThis.keyframes=style.sheet.cssRules[0];globalThis.frame=keyframes[0];
      globalThis.rules=keyframes.cssRules;globalThis.declaration=frame.style;
      globalThis.cssBefore=keyframes.cssText;
      globalThis.item=document.createElement('div');document.body.appendChild(item);item.style.animation='stable 100s';
      globalThis.animation=item.getAnimations()[0];
    "#).unwrap();
    crate::live_stylesheet::reset_live_stylesheet_mutation_metrics_for_test();
    assert_eq!(vm.eval(r#"
(() => {
  for(let index=0;index<20;index++) {
    for (const selector of ['body', '0%, body', 'to, body']) {
      let error;
      try { frame.keyText = selector; } catch (caught) { error = caught; }
      if (!(error instanceof DOMException) || error.name !== 'SyntaxError') throw Error('invalid selector');
      if (keyframes.appendRule(`${selector} { opacity: 0 }`) !== undefined) throw Error('invalid append');
    }
  }
  return frame.keyText==='0%' && keyframes.length===2 && keyframes[0]===frame &&
    keyframes.cssRules===rules && frame.style===declaration && keyframes.cssText===cssBefore &&
    keyframes.findRule('0%') === frame && keyframes.findRule('100%') === keyframes[1];
})()
"#).unwrap(), "true");
    let metrics = crate::live_stylesheet::live_stylesheet_mutation_metrics_for_test();
    assert_eq!(metrics.native_keyframe_mutations, 0);
    assert_eq!(metrics.native_rule_value_mutations, 0);
    assert_eq!(metrics.native_top_level_mutations, 0);
    assert_eq!(metrics.native_nested_mutations, 0);
}

#[test]
fn window_css_rule_and_media_lists_keep_live_indices_for_borrowed_members() {
    super::declarative_receivers::check_window_members(
        r#"
        const sheet = new other.CSSStyleSheet();
        sheet.replaceSync('@media print { b { color: red } }');
        const rule = sheet.cssRules[0];
        for (const [name, list] of [['CSSRuleList', sheet.cssRules], ['CSSRuleList', rule.cssRules],
                                     ['MediaList', sheet.media], ['MediaList', rule.media]]) {
          const proto = realm[name].prototype;
          const length = Object.getOwnPropertyDescriptor(proto, 'length').get;
          check(realm, list, length);
          check(realm, list, proto.item);
          const n = list.length;
          Object.setPrototypeOf(list, null);
          assert(length.call(list) === n && proto.item.call(list, n) === null, name + ': length and bounds');
          if (n) assert(Object.hasOwn(list, '0') && proto.item.call(list, 0) === list[0], 'index');
        }
        const append = realm.MediaList.prototype.appendMedium;
        check(realm, rule.media, append);
        append.call(rule.media, 'screen');
        assert(rule.media[1] === 'screen', 'live media');
        "#,
    );
}
