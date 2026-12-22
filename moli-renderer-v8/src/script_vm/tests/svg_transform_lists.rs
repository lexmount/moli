use super::*;

#[test]
fn svg_transform_matrix_validation_respects_read_only_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-transform-matrix-order.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_transform_matrix_order.js"))
        .unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "108");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__uiEventResults.passed").unwrap(), "108");
}

#[test]
fn svg_transform_lists_synchronize_items_and_validate_receivers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-transform-lists.test/");
    vm.eval("document.body.innerHTML = '<iframe></iframe>'")
        .unwrap();
    vm.eval(include_str!("svg_transform_lists.js")).unwrap();
    assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
    assert_eq!(vm.eval("__uiEventResults.total").unwrap(), "7392");
    assert_eq!(
        vm.eval("JSON.stringify(__uiEventResults.checks.filter(row => !row.passed).slice(0, 20))")
            .unwrap(),
        "[]"
    );
    assert_eq!(vm.eval("__uiEventResults.passed").unwrap(), "7392");
}

#[test]
fn svg_transform_borrowed_accessors_preserve_list_and_matrix_state() {
    let mut vm = new_storage_page_task_executor_test_vm("https://svg-transform-proxies.test/");
    vm.eval(
        r#"
      document.body.innerHTML = '<iframe></iframe>';
      const child = document.querySelector('iframe').contentWindow;
      const detached = child.document.implementation.createHTMLDocument('');
      const owner = detached.createElementNS('http://www.w3.org/2000/svg', 'g');
      owner.setAttribute('transform', 'translate(2 3) scale(4 5)');
      const animated = owner.transform, base = animated.baseVal, anim = animated.animVal;
      const transform = base.getItem(0), matrix = transform.matrix;
      globalThis.__transformNativeEntries = {owner, animated, base, anim, transform, matrix};
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval(r#"(() => {
      const t = __transformNativeEntries;
      const baseVal = Object.getOwnPropertyDescriptor(SVGAnimatedTransformList.prototype, 'baseVal').get;
      if (t.owner.transform !== t.animated || baseVal.call(t.animated) !== t.base || t.base[0] !== t.transform) return 'identity';
      SVGTransform.prototype.setTranslate.call(t.transform,20,30);
      if (t.matrix.e !== 20 || t.matrix.f !== 30 || t.transform.matrix !== t.matrix) return 'matrix identity';
      t.matrix.a = 7;
      if (t.transform.type !== 1 || t.anim[0].matrix.a !== 7 || t.base[0].matrix.e !== 20) return 'matrix writeback';
      const copy = t.base.appendItem(t.transform);
      if (copy === t.transform || Object.getPrototypeOf(copy) !== child.SVGTransform.prototype) return 'copy producer';
      t.transform.setScale(8,9);
      if (copy.matrix.a !== 7 || t.base.length !== 3 || t.matrix.a !== 8) return 'copy isolation';
      let rejected = 0, conversions = 0;
      const value = {valueOf(){conversions++;return 1}};
      for (const receiver of [new Proxy(t.transform, {}), Object.create(t.transform)]) {
        try { child.SVGTransform.prototype.setTranslate.call(receiver, value, value); }
        catch(e) { if (e instanceof child.TypeError) rejected++; }
      }
      const revoked = Proxy.revocable(t.base, {}); revoked.revoke();
      try { child.SVGTransformList.prototype.removeItem.call(revoked.proxy, value); }
      catch(e) { if (e instanceof child.TypeError) rejected++; }
      const forged = child.document.createElementNS('http://www.w3.org/2000/svg','svg').createSVGTransform();
      Object.setPrototypeOf(forged, child.SVGTransformList.prototype);
      try { child.SVGTransformList.prototype.clear.call(forged); }
      catch(e) { if (e instanceof child.TypeError) rejected++; }
      try { t.anim.clear(); }
      catch(e) { if (e instanceof child.DOMException && e.name === 'NoModificationAllowedError') rejected++; }
      return rejected === 5 && conversions === 0 ? 'ok' : JSON.stringify({rejected, conversions});
    })()"#).unwrap(), "ok");
}
