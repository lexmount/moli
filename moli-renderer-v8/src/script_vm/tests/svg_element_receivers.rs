use super::*;

fn assert_svg_element_receiver_probe(vm: &mut ScriptVm, expected_checks: usize) {
    vm.eval(include_str!("svg_element_receivers.js")).unwrap();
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
fn svg_element_members_share_producer_state_across_realms() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://svg-native-element-receivers.test/");
    vm.eval(
        r#"
      document.body.innerHTML = '<iframe></iframe>';
      const childWindow = document.querySelector('iframe').contentWindow;
      const detached = childWindow.document.implementation.createHTMLDocument('');
      globalThis.__nativeSvgReceivers = Object.create(null);
      for (const tag of ['text','tspan','textPath','pattern','linearGradient',
          'radialGradient','mask','clipPath','image','a']) {
        __nativeSvgReceivers[tag] = {
          target: detached.createElementNS('http://www.w3.org/2000/svg', tag),
        };
      }
    "#,
    )
    .unwrap();
    assert_svg_element_receiver_probe(&mut vm, 10982);
    assert_eq!(
        vm.eval(
            r#"(() => {
          const methods = ['getNumberOfChars','getComputedTextLength','getSubStringLength',
            'getStartPositionOfChar','getEndPositionOfChar','getExtentOfChar',
            'getRotationOfChar','getCharNumAtPosition','selectSubString'];
          for (const tag of ['text','tspan','textPath']) {
            const {target} = __nativeSvgReceivers[tag];
            let traps = 0;
            const author = new Proxy(target, {
              get() {traps++; throw 42;}, getPrototypeOf() {traps++; throw 42;},
            });
            const revoked = Proxy.revocable(target, {}); revoked.revoke();
            for (const name of methods) {
              const method = SVGTextContentElement.prototype[name];
              if (name === 'getNumberOfChars' || name === 'getComputedTextLength') {
                if (method.call(target) !== childWindow.SVGTextContentElement.prototype[name].call(target)) throw Error(name + ' borrowed method');
              } else {
                const sentinel = {}; let error, conversions = 0;
                const value = {
                  valueOf() {conversions++; throw sentinel;},
                  get x() {conversions++; throw sentinel;},
                };
                try {method.call(target, value, value);} catch (caught) {error = caught;}
                if (error !== sentinel || conversions !== 1) throw Error(name + ' native conversion');
              }
              for (const receiver of [author, revoked.proxy, Object.create(target)]) {
                let error, conversions = 0;
                const value = {
                  valueOf() {conversions++; throw 42;}, get x() {conversions++; throw 42;},
                };
                try {method.call(receiver, value, value);} catch (caught) {error = caught;}
                if (!(error instanceof TypeError) || conversions !== 0 || traps !== 0) {
                  throw Error(name + ' author proxy/conversion accepted');
                }
              }
            }
          }
          return true;
        })()"#,
        )
        .unwrap(),
        "true"
    );
}
