use super::*;

fn assert_svg_animated_number_probe(vm: &mut ScriptVm, expected_checks: usize) {
    vm.eval(include_str!("svg_animated_number.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(
        vm.eval("__uiEventResults.total").unwrap(),
        expected_checks.to_string()
    );
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_smil_numbers_and_integers_sample_live_attributes() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-smil-numbers.test/");
    vm.set_document_ready_state(crate::dom::native::DocumentReadyState::Complete)
        .unwrap();
    let result = vm
        .eval(
            r#"(() => {
        document.body.innerHTML = `<svg>
          <filter>
            <feConvolveMatrix order="3" targetX="1" divisor="20">
              <animate attributeName="targetX" from="1" to="4" dur="4s"/>
              <animate attributeName="order" from="3" by="-2 4" dur="4s" fill="freeze"/>
              <animate attributeName="divisor" by="12.5" dur="4s" repeatCount="2"
                       accumulate="sum" fill="freeze"/>
            </feConvolveMatrix>
            <feGaussianBlur stdDeviation="4 10">
              <animate attributeName="stdDeviation" to="20 30" dur="4s"/>
              <animate id="add" attributeName="stdDeviation" by="8" begin="1s" dur="4s"/>
              <animate attributeName="stdDeviation" to="50 invalid" begin="1s" dur="4s"/>
            </feGaussianBlur>
            <feGaussianBlur id="paced">
              <animate attributeName="stdDeviation" values="0 0;6 10;0 12" dur="4s"
                       calcMode="paced" keyTimes="0;0.8;1"/>
            </feGaussianBlur>
          </filter>
          <linearGradient><stop offset="25%">
            <animate attributeName="offset" to="75%" dur="4s"/>
          </stop></linearGradient>
        </svg>`;
        const svg = document.querySelector('svg');
        const matrix = svg.querySelector('feConvolveMatrix');
        const blur = svg.querySelector('feGaussianBlur');
        const offset = svg.querySelector('stop').offset;
        const number = matrix.divisor;
        const integer = matrix.targetX;
        const x = blur.stdDeviationX;
        const y = blur.stdDeviationY;
        svg.pauseAnimations();
        svg.setCurrentTime(2);
        const paced = svg.querySelector('#paced');
        const active = [integer.animVal, matrix.orderX.animVal, matrix.orderY.animVal,
                        number.animVal, x.animVal, y.animVal, offset.animVal,
                        paced.stdDeviationX.animVal, paced.stdDeviationY.animVal];
        const bases = [integer.baseVal, matrix.orderX.baseVal, matrix.orderY.baseVal,
                       number.baseVal, x.baseVal, y.baseVal, offset.baseVal];
        blur.setAttribute('stdDeviation', '6');
        const changedBase = [x.animVal, y.animVal, x.baseVal, y.baseVal];
        svg.querySelector('#add').remove();
        const withoutAdd = [x.animVal, y.animVal];
        svg.setCurrentTime(6);
        const repeated = [integer.animVal, matrix.orderX.animVal, matrix.orderY.animVal,
                          number.animVal, x.animVal, y.animVal, offset.animVal];
        svg.setCurrentTime(10);
        return JSON.stringify([active, bases, changedBase, withoutAdd, repeated, number.animVal]);
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "[[3,2,5,26.25,14,22,0.5,6,10],[1,3,3,20,4,10,0.25],[15,20,6,6],[13,18],[1,1,7,38.75,6,6,0.25],45]"
    );
}

#[test]
fn svg_animated_number_receivers_and_float_reflection() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-number-reflection.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    assert_svg_animated_number_probe(&mut vm, 31380);
}

#[test]
fn svg_animated_number_registered_proxies_share_owner_and_value_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-number-proxies.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    assert_svg_animated_number_probe(&mut vm, 31380);
    vm.eval(
        r#"
      const childWindow = document.querySelector('iframe').contentWindow;
      const detached = childWindow.document.implementation.createHTMLDocument('');
      globalThis.__nativeSvgNumberOwners = [];
      globalThis.__nativeSvgNumberValues = [];
      for (const [tag, name, members] of __svgNumberDefinitions) {
        for (const [member, attribute, component] of members) {
          const target = detached.createElementNS('http://www.w3.org/2000/svg', tag);
          __nativeSvgNumberOwners.push({tag, name, member, attribute, component, target});
          const owner = detached.createElementNS('http://www.w3.org/2000/svg', tag);
          __nativeSvgNumberValues.push({tag, member, attribute, component, owner, target: owner[member]});
        }
      }
    "#,
    )
    .unwrap();
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, _| {
        let global = scope.get_current_context().global(scope);
        for name in ["__nativeSvgNumberOwners", "__nativeSvgNumberValues"] {
            let key = crate::util::v8str(scope, name);
            let entries = global.get(scope, key.into()).unwrap();
            let entries = v8::Local::<v8::Array>::try_from(entries).unwrap();
            for index in 0..entries.length() {
                let entry = entries.get_index(scope, index).unwrap();
                let entry = v8::Local::<v8::Object>::try_from(entry).unwrap();
                let key = crate::util::v8str(scope, "target");
                let target = entry.get(scope, key.into()).unwrap();
                let target = v8::Local::<v8::Object>::try_from(target).unwrap();
                let handler = crate::util::new_null_prototype_object(scope);
                let proxy = v8::Proxy::new(scope, target, handler).unwrap();
                moli_webapi_declare::register_web_api_proxy(scope, proxy).unwrap();
                let key = crate::util::v8str(scope, "proxy");
                assert_eq!(
                    entry.create_data_property(scope, key.into(), proxy.into()),
                    Some(true)
                );
            }
        }
        Ok(())
    })
    .unwrap();
    assert_svg_animated_number_probe(&mut vm, 32106);
}
