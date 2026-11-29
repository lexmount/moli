use super::*;

#[test]
fn svg_smil_transform_lists_compose_and_update_retained_matrices() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-smil-transform-list.test/");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    let result = vm
        .eval(
            r#"(() => {
        document.body.innerHTML = `<svg>
          <g id="composed" transform="translate(3 5)">
            <animateTransform attributeName="transform" type="scale" from="2" to="4"
                dur="2s" repeatCount="2" accumulate="sum" additive="sum" fill="freeze"/>
            <animateTransform attributeName="transform" type="unsupported" from="7" to="11"
                begin="0.5s" dur="4s"/>
            <animateTransform attributeName="transform" type="rotate" from="0 10 20"
                by="90 0 0" begin="1s" dur="2s" additive="sum"/>
          </g>
          <g id="paced">
            <animateTransform attributeName="transform" values="0 0;0 10;30 10"
                calcMode="paced" dur="4s" fill="freeze"/>
          </g>
        </svg>`;
        const svg = document.querySelector('svg');
        const transform = document.getElementById('composed').transform;
        const paced = document.getElementById('paced').transform.animVal;
        svg.pauseAnimations();
        svg.setCurrentTime(1.5);
        const list = transform.animVal;
        const translation = list.getItem(0).matrix;
        const scale = list.getItem(1).matrix;
        const rotation = list.getItem(2);
        const pacedMatrix = paced.getItem(0).matrix;
        const initial = [list.numberOfItems, translation.e, scale.a, rotation.angle,
                         pacedMatrix.e, pacedMatrix.f];
        transform.baseVal.getItem(0).setTranslate(7, 11);
        svg.setCurrentTime(2.5);
        const updated = [translation.e, translation.f, scale.a, rotation.angle,
                         pacedMatrix.e, pacedMatrix.f, list[1].matrix === scale];
        svg.setCurrentTime(4);
        const finished = [scale.a, list.numberOfItems, rotation.angle, pacedMatrix.e,
                          transform.baseVal.numberOfItems, transform.baseVal[0].matrix.e];
        return JSON.stringify([initial, updated, finished]);
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "[[3,3,3.5,22.5,5,10],[7,11,6.5,67.5,15,10,true],[8,2,67.5,30,1,7]]"
    );
}

#[test]
fn svg_smil_lists_and_view_box_keep_live_animated_values() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-smil-value-lists.test/");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    let result = vm.eval(r#"(() => {
        document.body.innerHTML = `<svg viewBox="0 0 300 200">
          <animate attributeName="viewBox" by="10 -20 -100 -20" dur="4s" fill="freeze"/>
          <text x="20" rotate="10">
            <animate attributeName="x" from="20px" to="1in" dur="4s"/>
            <animate attributeName="rotate" from="0 40 80" to="30 70 110" dur="4s"/>
          </text>
          <polygon points="0,0 100,50">
            <animate attributeName="points" by="0,0 100,50" dur="4s"/>
            <animate attributeName="points" to="10,20 30" begin="1s" dur="4s"/>
          </polygon>
        </svg>`;
        const svg = document.querySelector('svg');
        const text = svg.querySelector('text');
        const polygon = svg.querySelector('polygon');
        svg.pauseAnimations();
        svg.setCurrentTime(2);
        const rotation = text.rotate.animVal;
        const retained = rotation.getItem(1);
        const length = text.x.animVal[0];
        const point = polygon.animatedPoints.getItem(1);
        const rect = svg.viewBox.animVal;
        const initial = [rotation.numberOfItems, rotation[0].value, retained.value,
                         length.value, length.unitType, point.x, point.y,
                         rect.x, rect.y, rect.width, rect.height];
        text.rotate.baseVal.getItem(0).value = 25;
        const afterBaseMutation = [rotation.numberOfItems, rotation[1] === retained, retained.value];
        svg.setCurrentTime(3);
        const later = [retained.value, length.value, length.unitType, point.x, point.y, rect.width];
        svg.setCurrentTime(6);
        const finished = [rotation.numberOfItems, rotation[0].value, retained.value,
                          length.value, length.unitType, point.x, point.y,
                          rect.x, rect.y, rect.width, rect.height, svg.viewBox.baseVal.width];
        return JSON.stringify([initial, afterBaseMutation, later, finished]);
    })()"#).unwrap();
    assert_eq!(
        result,
        "[[3,15,55,58,5,150,75,5,-10,250,190],[3,true,55],[62.5,77,8,175,87.5,225],[1,25,62.5,20,1,100,50,10,-20,200,180,300]]"
    );
}

#[test]
fn svg_value_lists_preserve_items_and_validate_receivers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-value-lists.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_value_lists.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "6864");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 20))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__uiEventResults.passed").unwrap(), "6864");
}

#[test]
fn svg_value_list_registered_proxies_share_native_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-value-list-proxies.test/");
    vm.eval(r#"
      document.body.innerHTML='<iframe></iframe>';
      const child=document.querySelector('iframe').contentWindow;
      const detached=child.document.implementation.createHTMLDocument('');
      const ns='http://www.w3.org/2000/svg', root=detached.createElementNS(ns,'svg');
      const entries={}, proxies={};
      for(const [kind,tag,attr] of [['Length','text','x'],['Number','text','rotate'],['Point','polygon','points']]){
        const owner=detached.createElementNS(ns,tag);owner.setAttribute(attr,'10 20 30 40');
        const animated=kind==='Point'?null:owner[attr];
        const base=animated?animated.baseVal:owner.points, anim=animated?animated.animVal:owner.animatedPoints;
        entries[kind+'Base']=base;entries[kind+'Anim']=anim;entries[kind+'Item']=base[0];entries[kind+'Readonly']=anim[0];
        if(animated)entries[kind+'Animated']=animated;
      }
      const individual=detached.createElementNS(ns,'rect');individual.setAttribute('x','9px');
      entries.individual=individual.x.baseVal;
      globalThis.__valueListEntries=entries;globalThis.__valueListProxies=proxies;
    "#).unwrap();
    let context_ptr = &vm.current_main_world().unwrap().context as *const _;
    vm.with_context_scope_by_ptr_and_checkpoint_for_test(context_ptr, |scope, _| {
        let global = scope.get_current_context().global(scope);
        let entries_key = crate::util::v8str(scope, "__valueListEntries");
        let entries = global.get(scope, entries_key.into()).unwrap();
        let entries = v8::Local::<v8::Object>::try_from(entries).unwrap();
        let proxies_key = crate::util::v8str(scope, "__valueListProxies");
        let proxies = global.get(scope, proxies_key.into()).unwrap();
        let proxies = v8::Local::<v8::Object>::try_from(proxies).unwrap();
        for name in [
            "LengthBase",
            "LengthAnim",
            "LengthItem",
            "LengthReadonly",
            "LengthAnimated",
            "NumberBase",
            "NumberAnim",
            "NumberItem",
            "NumberReadonly",
            "NumberAnimated",
            "PointBase",
            "PointAnim",
            "PointItem",
            "PointReadonly",
            "individual",
        ] {
            let key = crate::util::v8str(scope, name);
            let target = entries.get(scope, key.into()).unwrap();
            let target = v8::Local::<v8::Object>::try_from(target).unwrap();
            let handler = crate::util::new_null_prototype_object(scope);
            let proxy = v8::Proxy::new(scope, target, handler).unwrap();
            moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
            assert_eq!(
                proxies.create_data_property(scope, key.into(), proxy.into()),
                Some(true)
            );
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
      const p=__valueListProxies, t=__valueListEntries;
      for(const kind of ['Length','Number','Point']){
        const base=p[kind+'Base'], anim=p[kind+'Anim'], item=p[kind+'Item'], readonly=p[kind+'Readonly'];
        const prop=kind==='Point'?'x':kind==='Length'?'valueInSpecifiedUnits':'value';
        if(base[0]!==t[kind+'Item'])return kind+' index';
        if(kind!=='Point'&&(p[kind+'Animated'].baseVal!==t[kind+'Base']||p[kind+'Animated'].animVal!==t[kind+'Anim']))return kind+' animated';
        item[prop]=7;
        if(t[kind+'Item'][prop]!==7||anim[0][prop]!==7)return kind+' value';
        const copy=base.appendItem(item);
        if(copy===t[kind+'Item']||Object.getPrototypeOf(copy)!==child[kind==='Point'?'DOMPoint':'SVG'+kind].prototype)return kind+' copy';
        item[prop]=8;
        if(copy[prop]!==7||base.length!==(kind==='Point'?3:5))return kind+' isolation';
        if(kind==='Point'&&(item.toJSON().x!==8||item.matrixTransform().x!==8))return 'Point methods';
        if(kind==='Length'){
          item.newValueSpecifiedUnits(5,.1);
          if(item.valueInSpecifiedUnits!==Math.fround(.1))return 'Length units';
        }
        let rejected=0,conversions=0,traps=0;
        const index={valueOf(){conversions++;return 0;}};
        for(const receiver of [new Proxy(base,{get(){traps++;throw Error('trap');}}),Object.create(base)]){
          try{child['SVG'+kind+'List'].prototype.removeItem.call(receiver,index);}
          catch(e){if(e instanceof child.TypeError)rejected++;}
        }
        try{base.insertItemBefore(new Proxy(item,{}),index);}
        catch(e){if(e instanceof child.TypeError)rejected++;}
        try{readonly[prop]=9;}
        catch(e){if(e instanceof child.DOMException&&e.name==='NoModificationAllowedError')rejected++;}
        if(rejected!==4||conversions!==0||traps!==0)return JSON.stringify({kind,rejected,conversions,traps});
      }
      const clone=p.LengthBase.appendItem(p.individual);
      p.individual.value=6;
      return clone!==t.individual&&clone.value===9&&individual.x.baseVal.value===6?'ok':'individual attribute copy';
    })()"#).unwrap(),"ok");
}
