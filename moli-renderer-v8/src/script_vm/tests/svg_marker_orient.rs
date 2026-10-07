use super::*;

#[test]
fn svg_marker_orient_reflects_native_attributes_with_webidl_receiver_checks() {
    let mut vm = new_parsed_test_vm(
        "https://svg-marker-orient.test/",
        "<!doctype html><body><iframe></iframe></body>",
    );
    vm.eval(include_str!("svg_marker_orient.js")).unwrap();
    assert_eq!(
        vm.eval("__svgMarkerOrientResults.complete").unwrap(),
        "true"
    );
    assert_eq!(vm.eval("__svgMarkerOrientResults.total").unwrap(), "376");
    assert_eq!(
        vm.eval("JSON.stringify(__svgMarkerOrientResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn svg_marker_orient_accepts_borrowed_members_before_conversion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-marker-proxy.test/");
    vm.eval(
        r#"
      document.body.innerHTML = '<iframe></iframe>';
      globalThis.child = document.querySelector('iframe').contentWindow;
      globalThis.marker = child.document.implementation.createHTMLDocument('')
        .createElementNS('http://www.w3.org/2000/svg', 'marker');
    "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
      for (const realm of [window, child]) {
        const {get, set} = Object.getOwnPropertyDescriptor(realm.SVGMarkerElement.prototype, 'orient');
        let conversions = 0;
        if (set.call(marker, {toString() { conversions++; return '90deg'; }}) !== undefined ||
            conversions !== 1 || get.call(marker) !== '90deg' ||
            marker.getAttribute('orient') !== '90deg' || marker.orientAngle.baseVal.value !== 90)
          return false;
        let traps = 0;
        const author = new Proxy(marker, {get() { traps++; throw 42; }, getPrototypeOf() { traps++; throw 42; }});
        const revoked = Proxy.revocable(marker, {}); revoked.revoke();
        for (const receiver of [author, revoked.proxy, Object.create(marker)]) {
          for (const invoke of [() => get.call(receiver), () => set.call(receiver,
            {toString() { conversions++; throw 42; }})]) {
            let error; try { invoke(); } catch (value) { error = value; }
            if (Object.getPrototypeOf(error) !== realm.TypeError.prototype || conversions !== 1 || traps !== 0)
              return false;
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
