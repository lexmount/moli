use super::*;

#[test]
fn insert_adjacent_element_converts_interfaces_before_dom_validation() {
    let mut vm = new_parsed_test_vm(
        "https://adjacent-element-conversion.test/",
        "<!doctype html><body><iframe id=child></iframe></body>",
    );
    let count = vm
        .eval(include_str!(
            "../../../../tests/fixtures/insert-adjacent-element-conversion.js"
        ))
        .expect("insertAdjacentElement receiver and argument matrix");
    assert!(count.parse::<usize>().unwrap() > 1000);
}

#[test]
fn insert_adjacent_element_preserves_argument_identity_without_a_public_prototype() {
    let mut vm = new_parsed_test_vm(
        "https://adjacent-element-alias.test/",
        "<!doctype html><body><iframe id=child></iframe></body>",
    );
    vm.eval("globalThis.adjacentOwner=document.getElementById('child').contentWindow;globalThis.adjacentRoot=adjacentOwner.document.createElement('div');globalThis.adjacentNode=adjacentOwner.document.createElement('span');adjacentOwner.document.body.appendChild(adjacentRoot)").unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
      Object.setPrototypeOf(adjacentRoot, null);
      for (const realm of [window, adjacentOwner]) {
        const method = realm.Element.prototype.insertAdjacentElement;
        if (method.call(adjacentRoot, 'beforeend', adjacentNode) !== adjacentNode ||
            adjacentNode.parentNode !== adjacentRoot) return false;
        adjacentNode.remove();
        if (method.call(adjacentRoot, 'afterbegin', adjacentNode) !== adjacentNode ||
            Reflect.get(Node.prototype, 'firstChild', adjacentRoot) !== adjacentNode) return false;
        adjacentNode.remove();
      }
      return true;
    })()"#
        )
        .unwrap(),
        "true"
    );
}
