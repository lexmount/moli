use super::*;

#[test]
fn svg_rect_preserves_legacy_values_in_live_and_windowless_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-rect-geometry.test/");
    vm.eval(include_str!("svg_rect_geometry.js")).unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(
        vm.eval("__uiEventResults.complete && __uiEventResults.total === 750 && __uiEventResults.passed === 750")
            .unwrap(),
        "true"
    );
}

#[test]
fn rectangle_receivers_preserve_brands_and_conversion_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://rectangle-receivers.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("rectangle_receivers.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "11058");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 20))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__uiEventResults.passed").unwrap(), "11058");
}

#[test]
fn rectangle_borrowed_members_preserve_values_serialization_and_svg_writeback() {
    let mut vm = new_storage_page_task_executor_test_vm("https://rectangle-borrowed.test/");
    vm.eval(
        r#"
      document.body.innerHTML='<iframe></iframe>';
      const child=document.querySelector('iframe').contentWindow;
      const detached=child.document.implementation.createHTMLDocument('');
      const root=detached.createElementNS('http://www.w3.org/2000/svg','svg');
      root.setAttribute('viewBox','10 20 30 40');
      const animated=root.viewBox;
      globalThis.__rectangleEntries={
        mutable:new child.DOMRect(1,2,-3,-4),readonly:new child.DOMRectReadOnly(5,6,-7,-8),
        base:animated.baseVal,anim:animated.animVal,animated,root
      };
    "#,
    )
    .unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let entries_key = crate::util::v8str(scope, "__rectangleEntries");
        let entries = global.get(scope, entries_key.into()).unwrap();
        let entries = v8::Local::<v8::Object>::try_from(entries).unwrap();
        for (name, snapshot_name) in [
            ("mutable", "mutableSnapshot"),
            ("readonly", "readonlySnapshot"),
        ] {
            let key = crate::util::v8str(scope, name);
            let target = entries.get(scope, key.into()).unwrap();
            let target = v8::Local::<v8::Object>::try_from(target).unwrap();
            let instance = moli_webapi_declare::WebApiInstance::from_object(scope, target).unwrap();
            let payload =
                crate::context_bootstrap::geometry_clone_payload_from_instance(scope, instance)
                    .unwrap();
            let snapshot =
                crate::context_bootstrap::build_geometry_object_from_clone_payload(scope, payload);
            let snapshot_key = crate::util::v8str(scope, snapshot_name);
            assert_eq!(
                entries.create_data_property(scope, snapshot_key.into(), snapshot.into()),
                Some(true)
            );
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
      const entries=__rectangleEntries,own=(kind,name)=>Object.getOwnPropertyDescriptor(child[kind].prototype,name);
      let traps = 0;
      const trap = () => {traps++; throw Error('proxy trap')};
      for(const [name,kind] of [['mutable','DOMRect'],['readonly','DOMRectReadOnly']]){
        const target = entries[name];
        const expected = target.toJSON();
        Object.setPrototypeOf(target, null);
        const json=child.DOMRectReadOnly.prototype.toJSON.call(target);
        if(Object.getPrototypeOf(json)!==child.Object.prototype)return name+' JSON realm';
        for(const field of ['x','y','width','height','top','right','bottom','left']){
          const proto=['x','y','width','height'].includes(field)?kind:'DOMRectReadOnly';
          if(own(proto,field).get.call(target)!==expected[field]||json[field]!==expected[field])return name+' '+field;
        }
        const clone=structuredClone(target),snapshot=entries[name+'Snapshot'];
        if(Object.getPrototypeOf(clone)!==globalThis[kind].prototype||clone.x!==expected.x||clone.width!==expected.width)return name+' clone';
        if(Object.getPrototypeOf(snapshot)!==globalThis[kind].prototype||snapshot.x!==expected.x||snapshot.width!==expected.width)return name+' native payload';
        let cloneError;
        try{structuredClone(new Proxy(target, {get: trap, getPrototypeOf: trap}));}catch(e){cloneError=e;}
        if(!(cloneError instanceof DOMException)||cloneError.name!=='DataCloneError')return name+' proxy serialization capability';
        if(kind==='DOMRect'){
          own(kind,'x').set.call(target,9);
          if(own(kind,'x').get.call(target)!==9||clone.x!==1||snapshot.x!==1)return name+' shared mutation';
        }else{
          let converted=0,error;
          try{own('DOMRect','x').set.call(target,{valueOf(){converted++;return 9;}});}catch(e){error=e;}
          if(!(error instanceof child.TypeError)||converted!==0||own(kind,'x').get.call(target)!==5)return name+' mutation rejected';
        }
      }
      for (const value of [entries.animated, entries.base, entries.anim]) Object.setPrototypeOf(value, null);
      for(const [name,entry] of [['baseVal','base'],['animVal','anim']]){
        if(own('SVGAnimatedRect',name).get.call(entries.animated)!==entries[entry])return 'animated '+name;
      }
      const x=own('SVGRect','x');
      if(x.get.call(entries.base)!==10||x.get.call(entries.anim)!==10)return 'SVG shared reads';
      root.setAttribute('viewBox','50 60 70 80');
      if(x.get.call(entries.base)!==50||x.get.call(entries.anim)!==50)return 'SVG retained synchronization';
      x.set.call(entries.base,{valueOf(){root.setAttribute('viewBox','1 2 3 4');return 7;}});
      if(root.getAttribute('viewBox')!=='7 2 3 4'||x.get.call(entries.anim)!==7)return 'SVG reentrant write';
      let conversions=0,error;
      try{x.set.call(entries.anim,{valueOf(){conversions++;return 8;}});}catch(e){error=e;}
      if(conversions!==1||!(error instanceof child.DOMException)||error.name!=='NoModificationAllowedError')return 'SVG readonly conversion';
      const sentinel={};
      try{x.set.call(entries.anim,{valueOf(){throw sentinel;}});return 'missing conversion error';}catch(e){if(e!==sentinel)return 'wrong conversion error';}
      const rect=child.SVGSVGElement.prototype.createSVGRect.call(entries.root);
      if(Object.getPrototypeOf(rect)!==child.SVGRect.prototype||rect.x!==0)return 'factory native receiver';
      rect.x=5;if(root.getAttribute('viewBox')!=='7 2 3 4')return 'factory detached';
      for(const receiver of [new Proxy(entries.base,{get:trap,getPrototypeOf:trap}),Object.create(entries.base)]){
        let converted=0,error;
        try{x.set.call(receiver,{valueOf(){converted++;return 1;}});}catch(e){error=e;}
        if(!(error instanceof child.TypeError)||converted!==0)return 'author proxy rejected';
      }
      return traps===0?'ok':'unexpected proxy trap';
    })()"#,
        )
        .unwrap(),
        "ok"
    );
}
