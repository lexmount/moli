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
fn svg_animated_number_receivers_and_float_reflection() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-number-reflection.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    assert_svg_animated_number_probe(&mut vm, 31380);
}

#[test]
fn svg_animated_number_borrowed_getters_and_setters_preserve_owner_and_value_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-number-borrowed.test/");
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
    assert_svg_animated_number_probe(&mut vm, 32106);
}
