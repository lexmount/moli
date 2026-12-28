use super::*;

#[test]
fn oilpan_text_getters_preserve_code_units_and_return_independent_strings() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.values = [
          '', '\0', 'a\0b', '\u00ff'.repeat(128), '中文𠮷'.repeat(512),
          '\ud800', '\udc00', '\ud800\0\udc00', 'a\ud800😀\udc00b', '\ufffd'
        ];
        globalThis.boxes = values.map(value => {
          const box = document.createElement('span');
          box.appendChild(document.createTextNode(value));
          return box;
        });
        globalThis.saved = boxes.map(box => box.textContent);
        globalThis.checkText = (box, expected) => {
          const text = box.firstChild;
          return text.data === expected && text.length === expected.length &&
            text.nodeValue === expected && text.textContent === expected &&
            text.wholeText === expected && box.textContent === expected &&
            box.nodeValue === null;
        };
        "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"boxes.every((box, i) => {
              if (!checkText(box, values[i])) return false;
              box.firstChild.data = '\ud801';
              if (!checkText(box, '\ud801')) return false;
              // These two strings have the same lossy scalar representation.
              box.firstChild.nodeValue = '\ufffd';
              return checkText(box, '\ufffd');
            })"#
        )
        .unwrap(),
        "true"
    );
    vm.eval("boxes = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("saved.every((s, i) => s === values[i])").unwrap(),
        "true"
    );
}

#[test]
fn oilpan_text_content_and_whole_text_observe_different_boundaries() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.root = document.createDocumentFragment();
        globalThis.left = root.appendChild(document.createTextNode('a\0中'));
        root.appendChild(document.createTextNode(''));
        root.appendChild(document.createTextNode('b\ud83d'));
        globalThis.right = root.appendChild(document.createTextNode('\ude00c'));
        globalThis.barrier = root.appendChild(document.createComment('ignore\udc00'));
        const nested = root.appendChild(document.createElement('i'));
        nested.appendChild(document.createTextNode('𠮷'));
        globalThis.pi = root.appendChild(document.createProcessingInstruction('test', 'ignore'));
        root.appendChild(document.createTextNode('\ud800'));
        "#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
              const expected = 'a\0中b😀c';
              if (root.textContent !== expected + '𠮷\ud800' ||
                  left.wholeText !== expected || right.wholeText !== expected ||
                  right.data !== '\ude00c' || barrier.textContent !== 'ignore\udc00' ||
                  pi.nodeValue !== 'ignore' || pi.textContent !== 'ignore') return false;
              root.insertBefore(barrier, right);
              return root.textContent === expected + '𠮷\ud800' &&
                left.wholeText === 'a\0中b\ud83d' && right.wholeText === '\ude00c' &&
                document.textContent === null && document.doctype.textContent === null;
            })()"#
        )
        .unwrap(),
        "true"
    );
}
