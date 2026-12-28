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

#[test]
fn text_content_reads_a_single_unwrapped_child_without_issuing_node_ids() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const root = document.createElement("div");
            root.innerHTML = "<article><span><b>SKU-17</b></span></article>";
            const cell = root.firstElementChild.firstElementChild.firstElementChild;
            const read = Object.getOwnPropertyDescriptor(Node.prototype, "textContent").get;
            Object.setPrototypeOf(cell, null);
            globalThis.readCell = () => read.call(cell);
        })()"#,
    )
    .unwrap();

    let counts = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test();
    let initial = counts(&vm);
    assert_eq!((initial.1, initial.2), (4, 0));
    assert_eq!(vm.eval("globalThis.saved = readCell()").unwrap(), "SKU-17");
    assert_eq!(counts(&vm), initial);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("saved === 'SKU-17' && readCell() === saved")
            .unwrap(),
        "true"
    );
    assert_eq!(counts(&vm), initial);
}

#[test]
fn text_reads_keep_dom_string_units_and_reject_impostors_before_conversion() {
    let mut vm = detached_vm();
    let result = vm
        .eval(
            r#"
        (() => {
          const {get, set} = Object.getOwnPropertyDescriptor(Node.prototype, "textContent");
          let conversions = 0;
          const value = {toString() { ++conversions; return "replaced"; }};
          for (const target of [{}, Object.create(Node.prototype), new Proxy(document.body, {})]) {
            for (const op of [get, set]) {
              try { op.call(target, value); return "accepted"; }
              catch (error) { if (!(error instanceof TypeError)) throw error; }
            }
          }
          if (conversions) return "converted";
          const attr = document.createAttribute("data-test");
          set.call(attr, value);
          if (get.call(attr) !== "replaced" || conversions !== 1) return "attribute";
          const parent = document.createElement("section");
          parent.innerHTML = "<i>old</i><b>two</b>";
          const leaf = parent.firstChild.firstChild;
          const surrogate = String.fromCharCode(0xd800);
          leaf.data = "x" + surrogate;
          if (get.call(leaf) !== "x" + surrogate ||
              get.call(parent.firstChild) !== "x" + surrogate ||
              get.call(parent) !== "x" + surrogate + "two") return "units";
          set.call(parent, {toString() {
            parent.firstChild.remove();
            return "new";
          }});
          if (get.call(parent) !== "new" || get.call(leaf) !== "x" + surrogate) return "mutation";
          return get.call(document) === null ? "ok" : "document";
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn node_text_access_preserves_receiver_checks_and_observable_property_order() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
                const {get, set} = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent');
                const parent = document.createElement('section');
                parent.innerHTML = '<!--skip--><em>A</em><span>B</span>';
                const first = parent.firstElementChild, list = parent.children;
                let conversions = 0;
                const input = {toString() {
                    conversions++;
                    first.firstChild.data = 'changed';
                    return list[1].textContent + '\ud800';
                }};
                for (const target of [{}, null, Object.create(Node.prototype), Object.create(first),
                                      new Proxy(first, {}), list, parent.childNodes]) {
                    for (const op of [get, set]) {
                        try { op.call(target, input); return 'accepted ' + op.name; }
                        catch (error) { if (!(error instanceof TypeError)) throw error; }
                    }
                }
                if (conversions) return 'converted invalid receiver';
                const attr = document.createAttribute('data-m');
                set.call(attr, input);
                if (conversions !== 1 || get.call(attr) !== 'B\ud800' ||
                    get.call(first) !== 'changed') return 'attribute';
                const prior = list[1];
                prior.note = 31;
                Object.defineProperty(first, 'textContent', {get() {
                    prior.remove();
                    parent.appendChild(document.createElement('b')).textContent = 'C';
                    return get.call(this);
                }});
                const a = parent.firstElementChild.textContent, b = parent.children[1].textContent;
                if (a !== 'changed' || b !== 'C' || prior.note !== 31 ||
                    list !== parent.children || list[1] === prior) return 'reentry';
                set.call(first, input);
                Object.setPrototypeOf(first, null);
                return conversions === 2 && get.call(first) === 'C\ud800' ? 'ok' : 'brand';
            })()"#
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn node_reads_share_live_text_but_keep_expandos_local_to_their_world() {
    let mut vm = detached_vm();
    vm.eval(
        r#"document.body.innerHTML = '<section><em>Main</em><span>B</span></section>';
        globalThis.box = document.body.firstElementChild;
        globalThis.view = box.children;
        globalThis.saved = box.firstElementChild;
        saved.marker = view.marker = view[1].marker = 13;
        void 0"#,
    )
    .unwrap();
    let world = vm.create_isolated_world("node-read", false).unwrap();
    assert_eq!(
        vm.eval_in_isolated_context(
            world,
            r#"(() => {
                const box = document.body.firstElementChild;
                const a = box.firstElementChild, list = box.children;
                if (a !== list[0] || a.marker || list.marker || list[1].marker) return false;
                a.marker = list.marker = list[1].marker = 27;
                list[1].firstChild.data = 'new\udfff';
                return a.textContent === 'Main';
            })()"#
        )
        .unwrap(),
        "true"
    );
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"box.firstElementChild === saved && view === box.children &&
            view.marker === 13 && saved.marker === 13 && view[1].marker === 13 &&
            box.children[1].textContent === 'new\udfff'"#
        )
        .unwrap(),
        "true"
    );
    vm.destroy_isolated_world_context(world);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("box.firstElementChild === saved && box.children[1].textContent === 'new\\udfff'")
            .unwrap(),
        "true"
    );
}

#[test]
fn node_reads_keep_the_original_receiver_across_frame_navigation() {
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.frame = document.createElement('iframe');
        frame.srcdoc = '<section><i>A</i><b>B</b></section>';
        document.body.appendChild(frame); void 0"#,
    )
    .unwrap();
    vm.drain_pending_child_frame_work_for_test();
    vm.eval(
        r#"globalThis.box = frame.contentDocument.body.firstElementChild;
        globalThis.oldFirst = box.firstElementChild;
        globalThis.oldList = box.children;
        globalThis.readText =
            Object.getOwnPropertyDescriptor(frame.contentWindow.Node.prototype, 'textContent').get;
        oldFirst.marker = oldList[1].marker = 89;
        frame.srcdoc = '<section><i>X</i><b>Y</b></section>'; void 0"#,
    )
    .unwrap();
    vm.drain_pending_child_frame_work_for_test();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const current = frame.contentDocument.body.firstElementChild;
                const get = Object.getOwnPropertyDescriptor(Node.prototype, 'textContent').get;
                return oldFirst === box.firstElementChild && oldList === box.children &&
                    get.call(oldFirst) === 'A' && readText.call(oldList[1]) === 'B' &&
                    oldFirst.marker === 89 && oldList[1].marker === 89 &&
                    current.firstElementChild.textContent === 'X' &&
                    current.children[1].textContent === 'Y' &&
                    !current.firstElementChild.marker && !current.children[1].marker;
            })()"#
        )
        .unwrap(),
        "true"
    );
}
