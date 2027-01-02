use super::*;

#[test]
fn delete_commands_read_the_actual_caret_of_the_command_document() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const el = document.body.appendChild(document.createElement('div'));
            el.contentEditable = 'true';
            el.innerHTML = 'abc';
            el.focus();
            const s = getSelection();
            s.setBaseAndExtent(el.firstChild, 2, el.firstChild, 1);
            const fail = () => { throw new Error('unexpected public DOM hook'); };

            s.collapse(el.firstChild, 1);
            document.getSelection = fail;
            for (const name of ['isCollapsed','anchorNode','anchorOffset']) {
                Object.defineProperty(s, name, {get:fail, configurable:true});
            }
            if (!document.execCommand('forwardDelete') || el.textContent !== 'ac') return false;
            if (!document.execCommand('delete') || el.textContent !== 'c') return false;
            s.removeAllRanges();
            return !document.execCommand('delete') && el.textContent === 'c';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn child_document_parser_updates_live_ranges_on_removal_and_reparenting() {
    let mut vm = new_parsed_test_vm(
        "https://parser-live-ranges.test/",
        "<!doctype html><body></body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  for (const reparent of [false, true]) {
    const iframe = document.body.appendChild(document.createElement("iframe"));
    const doc = iframe.contentDocument;
    doc.open();
    doc.write('<!doctype html><p>ab</p><div id="target"><b><section id="section"><span>cd</span>');
    const target = doc.getElementById("target");
    const section = doc.getElementById("section");
    let oldParent;
    if (reparent) {
      oldParent = doc.body.appendChild(doc.createElement("div"));
      oldParent.append(doc.createElement("span"), section);
    } else {
      oldParent = doc.body;
      oldParent.append(section);
      section.append(target);
    }

    const range = doc.createRange();
    range.selectNodeContents(section.firstChild.firstChild);
    const selection = iframe.contentWindow.getSelection();
    selection.addRange(range);
    doc.write("</b>");
    doc.close();

    const composed = selection.getComposedRanges()[0];
    if (reparent ? section.parentNode !== target : section.isConnected) {
      throw new Error("parser did not perform the expected tree mutation");
    }
    if (range.startContainer !== oldParent || range.endContainer !== oldParent ||
        range.startOffset !== 1 || range.endOffset !== 1 || !range.collapsed) {
      throw new Error("live Range did not collapse at the old child position");
    }
    if (selection.getRangeAt(0) !== range || selection.anchorNode !== oldParent ||
        selection.focusNode !== oldParent || selection.anchorOffset !== 1 ||
        selection.focusOffset !== 1 || composed.startContainer !== oldParent ||
        composed.endContainer !== oldParent || composed.startOffset !== 1 ||
        composed.endOffset !== 1) {
      throw new Error("Selection endpoints did not follow the live Range");
    }
    iframe.remove();
  }
  return "ok";
})()
"#,
        )
        .expect("child parser removal and reparenting should update live ranges");
    assert_eq!(result, "ok");
}

#[test]
fn stable_both_edges_preserve_numeric_layout_and_scroll_ranges() {
    let mut vm = new_storage_test_vm("https://both-edges-numeric-layout.test/");
    vm.eval(
        r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement("html"));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement("body"));
          }
          document.documentElement.style.margin = "0";
          document.body.style.margin = "0";
          document.body.innerHTML = ["block", "flex", "grid"].map(display => `
            <div id="${display}" style="display:${display};width:200px;height:100px;overflow:scroll;scrollbar-gutter:stable both-edges">
              <div style="width:100%;height:100%"></div>
            </div>`).join("") + `
            <div id="overflow" style="width:200px;height:100px;overflow:scroll;scrollbar-gutter:stable both-edges">
              <div style="width:400px;height:200px"></div>
            </div>`;
        })()
        "#,
    )
    .expect("both-edge numeric layout fixture should initialize");
    publish_layout_for_test(&mut vm);

    assert_eq!(
        vm.eval(
            r#"
            JSON.stringify(["block", "flex", "grid", "overflow"].map(id => {
              const scroller = document.getElementById(id);
              const child = scroller.firstElementChild;
              return [
                scroller.clientWidth,
                scroller.clientHeight,
                scroller.scrollWidth,
                scroller.scrollHeight,
                child.offsetWidth,
                child.offsetHeight,
              ];
            }))
            "#,
        )
        .expect("both-edge numeric layout metrics should evaluate"),
        "[[200,100,200,100,200,100],[200,100,200,100,200,100],[200,100,200,100,200,100],[200,100,400,200,400,200]]"
    );
}
#[cfg(feature = "devtools")]
#[test]
fn design_mode_typing_does_not_replace_the_body_for_a_noneditable_selection() {
    let mut vm = new_parsed_test_vm(
        "https://design-mode-typing.test/",
        "<!doctype html><body><div></div><p contenteditable=false>read only</p></body>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        const shadow = host.attachShadow({mode:"open"});
        shadow.textContent = "outside";
        const original = document.body.innerHTML;
        document.designMode = "on";
        document.body.focus();
        getSelection().collapse(shadow.firstChild, 1);
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("host.isConnected && shadow.textContent === 'outside' && document.body.innerHTML === original").unwrap(),
        "true"
    );
    vm.eval("getSelection().collapse(document.querySelector('p').firstChild, 1);")
        .unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("document.body.innerHTML === original").unwrap(),
        "true"
    );
}

#[test]
fn set_range_text_validates_range_before_clamping_offsets() {
    let mut vm = new_storage_test_vm("https://forms-selection-set-range-text-order.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const failures = [];
              const cases = [
                ['abc', 100, 99, 'IndexSizeError', 'abc'],
                ['abc', 4, 3, 'IndexSizeError', 'abc'],
                ['abc', 3, 2, 'IndexSizeError', 'abc'],
                ['', 1, 0, 'IndexSizeError', ''],
                ['abc', -1, -2, 'IndexSizeError', 'abc'],
                ['abc', 99, 100, null, 'abcY'],
                ['abc', 100, 100, null, 'abcY'],
                ['abc', 1, 100, null, 'aY'],
                ['abc', 2 ** 32, 1, null, 'Ybc'],
                ['', 0, 0, null, 'Y']
              ];
              for (const type of ['text', 'search', 'tel', 'url', 'password', 'textarea']) {
                for (const connected of [false, true]) {
                  const field = document.createElement(type === 'textarea' ? 'textarea' : 'input');
                  if (type !== 'textarea') field.type = type;
                  if (connected) {
                    (document.body || document.documentElement || document).appendChild(field);
                  }
                  for (const [value, start, end, expectedError, expectedValue] of cases) {
                    field.value = value;
                    field.setSelectionRange(1, 2, 'backward');
                    const selection = () => JSON.stringify([
                      field.selectionStart, field.selectionEnd, field.selectionDirection
                    ]);
                    const beforeSelection = selection();
                    let errorName = null;
                    let isIndexSizeError = false;
                    try {
                      field.setRangeText('Y', start, end);
                    } catch (error) {
                      errorName = error.name;
                      isIndexSizeError = error instanceof DOMException && error.code === 1;
                    }
                    if (errorName !== expectedError || field.value !== expectedValue ||
                        (expectedError && (!isIndexSizeError || selection() !== beforeSelection))) {
                      failures.push({
                        type, connected, value, start, end, expectedError, expectedValue,
                        errorName, actualValue: field.value, isIndexSizeError,
                        beforeSelection, afterSelection: selection()
                      });
                    }
                  }
                  field.remove();
                }
              }
              return JSON.stringify(failures);
            })()
            "#,
        )
        .expect("setRangeText range validation and clamping should evaluate");

    assert_eq!(result, "[]");
}
#[test]
fn set_range_text_preserve_mode_adjusts_selection_by_replacement_delta() {
    let mut vm = new_storage_test_vm("https://forms-selection-set-range-text.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'text';

              input.value = 'hello world';
              input.setSelectionRange(6, 11);
              input.setRangeText('xy', 0, 5, 'preserve');
              const afterPrefixReplacement = [
                input.value,
                input.selectionStart,
                input.selectionEnd
              ].join(':');

              input.value = 'abcdef';
              input.setSelectionRange(1, 3);
              input.setRangeText('Z', 2, 4, 'preserve');
              const afterOverlapReplacement = [
                input.value,
                input.selectionStart,
                input.selectionEnd
              ].join(':');

              return [afterPrefixReplacement, afterOverlapReplacement].join('|');
            })()
            "#,
        )
        .expect("setRangeText preserve mode should adjust selection positions");

    assert_eq!(result, "xy world:3:8|abZef:1:3");
}
#[test]
fn range_stringifier_uses_child_offsets_and_preserves_utf16() {
    let mut vm = new_parsed_test_vm(
        "https://range-stringifier.test/",
        "<!doctype html><div><p><b>outside</b><em hidden>left</em></p><p><b>right</b><em>outside</em></p></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const root = document.querySelector("div");
  const left = root.firstChild;
  const right = root.lastChild;
  const range = document.createRange();
  range.setStart(left, 1);
  range.setEnd(right, 1);
  const acrossElements = range.toString();
  range.setStart(left.lastChild.firstChild, 2);
  const fromText = range.toString();
  range.setStart(left, left.childNodes.length);
  range.setEnd(right, 0);
  const betweenSubtrees = range.toString();

  const xml = document.implementation.createDocument(null, "root");
  const cdata = xml.createCDATASection("\uD83D\uDE00");
  const next = xml.createTextNode("\uD800!");
  xml.documentElement.append(cdata, next);
  const xmlRange = xml.createRange();
  xmlRange.setStart(cdata, 1);
  xmlRange.setEnd(next, 1);
  const partial = xmlRange.toString();
  return JSON.stringify([
    acrossElements, fromText, betweenSubtrees,
    partial.length, partial.charCodeAt(0), partial.charCodeAt(1),
  ]);
})()
"#,
        )
        .expect("Range.toString should follow native DOM boundaries");
    assert_eq!(result, r#"["leftright","ftright","",2,56832,55296]"#);
}

#[test]
fn selection_collapses_to_removed_editing_host_position() {
    let mut vm = new_storage_test_vm("https://selection-editing-host-removal.test/");

    let result = vm
        .eval(
            r##"
(() => {
  const container = document.createElement("div");
  (document.body || document.documentElement || document).appendChild(container);

  function probe(action) {
    container.textContent = "";
    const editingHost = document.createElement("div");
    editingHost.contentEditable = true;
    editingHost.innerHTML = "ABC<br>";
    const wrapper = action === "ancestor-remove" ? document.createElement("div") : null;
    if (wrapper) {
      wrapper.appendChild(editingHost);
      container.appendChild(wrapper);
    } else {
      container.appendChild(editingHost);
    }
    editingHost.focus();
    const selection = getSelection();
    selection.collapse(editingHost, 0);
    if (action === "remove") {
      editingHost.remove();
    } else if (action === "ancestor-remove") {
      wrapper.remove();
    } else if (action === "replace-with-self") {
      editingHost.replaceWith(editingHost);
    } else {
      container.replaceChild(editingHost, editingHost);
    }
    const range = selection.getRangeAt(0);
    return [
      selection.anchorNode === container,
      selection.anchorOffset,
      selection.focusNode === container,
      selection.focusOffset,
      range.startContainer === container,
      range.startOffset,
      range.endContainer === container,
      range.endOffset
    ].join(":");
  }

  return [
    probe("remove"),
    probe("ancestor-remove"),
    probe("replace-with-self"),
    probe("replace-child-self")
  ].join("|");
})()
"##,
        )
        .expect("editing-host removal selection probe should evaluate");

    assert_eq!(
        result,
        "true:0:true:0:true:0:true:0|true:0:true:0:true:0:true:0|true:0:true:0:true:0:true:0|true:0:true:0:true:0:true:0"
    );
}
#[test]
fn adding_a_range_focuses_its_editor_after_storing_it() {
    let mut vm = new_storage_html_test_vm("https://selection-add-range-focus.test/");
    let result = vm.eval(r##"
        (() => {
            document.body.innerHTML='<div contenteditable><span>first</span></div><div contenteditable>second</div>';
            const [first,second]=document.querySelectorAll('div');
            const selection=getSelection();
            const range=document.createRange();
            range.selectNodeContents(first.firstChild.firstChild);
            let atFocus='';
            first.onfocus=()=>{atFocus=selection.toString();};
            selection.removeAllRanges();
            selection.addRange(range);
            if (document.activeElement!==first || atFocus!=='first') return 'focus:'+atFocus;
            const extra=document.createRange();
            extra.selectNodeContents(second);
            selection.addRange(extra);
            if (selection.getRangeAt(0)!==range || document.activeElement!==first) return 'extra';
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn design_mode_commands_use_the_document_root_outside_the_body() {
    let mut vm = new_parsed_test_vm(
        "https://design-mode-commands.test/",
        "<!doctype html><head style='display:block'></head><body><p>ab</p></body>",
    );
    vm.eval(
        r#"
(() => {
  const root = document.documentElement;
  const selection = getSelection();
  const events = [];
  document.addEventListener("input", e => events.push(e.target));
  document.designMode = "on";
  function typeIn(element, host) {
    element.textContent = "ab";
    selection.collapse(element.firstChild, 1);
    const changed = document.execCommand("insertText", false, "X");
    if (changed !== Boolean(host) || element.textContent !== (host ? "aXb" : "ab") ||
        events.length !== (host ? 1 : 0) || (host && events.pop() !== host)) {
      throw new Error(element.outerHTML + " inputs: " + events.length);
    }
  }
  const inHead = document.head.appendChild(document.createElement("div"));
  const after = root.appendChild(document.createElement("div"));
  typeIn(inHead, root);
  typeIn(after, root);
  typeIn(document.body.firstChild, document.body);
  const readonly = root.appendChild(document.createElement("div"));
  readonly.contentEditable = "false";
  typeIn(readonly, null);
  const nested = readonly.appendChild(document.createElement("div"));
  nested.contentEditable = "true";
  typeIn(nested, nested);
  document.designMode = "off";
  typeIn(after, null);
})()
"#,
    )
    .expect("commands must respect the document editing host and non-editable islands");
}

#[cfg(feature = "devtools")]
#[test]
fn design_mode_keyboard_edits_follow_the_selection_outside_the_body() {
    let mut vm = new_parsed_test_vm(
        "https://design-mode-keys.test/",
        "<!doctype html><body><p>unchanged</p></body>",
    );
    vm.eval(
        r#"
        document.designMode = "on";
        const block = document.createElement("div");
        block.textContent = "abcd";
        document.documentElement.appendChild(block);
        document.body.focus();
        const range = document.createRange();
        range.setStart(block.firstChild, 2);
        range.collapse(true);
        getSelection().removeAllRanges();
        getSelection().addRange(range);
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("document.documentElement.innerHTML").unwrap(),
        "<head></head><body><p>unchanged</p></body><div>ab</div><div>cd</div>"
    );
    vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("document.documentElement.innerHTML").unwrap(),
        "<head></head><body><p>unchanged</p></body><div>abcd</div>"
    );
}

#[test]
fn design_mode_deletion_beside_the_body_leaves_it_connected() {
    let mut vm = new_parsed_test_vm(
        "https://design-mode-body-edge.test/",
        "<!doctype html><body><p>unchanged</p></body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
    const root = document.documentElement;
    const body = document.body;
    const index = Array.from(root.childNodes).indexOf(body);
    document.designMode = "on";
    let inputs = 0;
    document.addEventListener("input", () => ++inputs);
    for (const [command, offset] of [["delete", index + 1], ["forwardDelete", index]]) {
        getSelection().collapse(root, offset);
        document.execCommand(command);
        if (document.body !== body || body.innerHTML !== "<p>unchanged</p>" || inputs)
            return command + " " + root.innerHTML + " inputs " + inputs;
    }
    return "ok";
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[cfg(feature = "devtools")]
#[test]
fn design_mode_keyboard_deletion_spans_only_the_joined_body_boundary() {
    let mut vm = new_parsed_test_vm(
        "https://design-mode-join.test/",
        "<!doctype html><title>preserved</title><body>def</body>",
    );
    vm.eval(r#"
        const root = document.documentElement;
        const body = document.body;
        const sel = getSelection();
        document.designMode = "on";
        body.focus();
        const events = [];
        let neighbor, original;
        document.addEventListener("beforeinput", event => {
            const [r] = event.getTargetRanges();
            events.push([event.target, r && body.contains(r.startContainer) !== body.contains(r.endContainer)]);
        });
        document.addEventListener("input", event => events.push([event.target, true]));
        function setup(before, key) {
            neighbor = document.createElement("div");
            neighbor.textContent = before ? "abc" : "def";
            body.innerHTML = before ? "<p>def</p>" : "<p>abc</p>";
            root.insertBefore(neighbor, before ? body : null);
            original = root.innerHTML;
            const inside = (key === "Backspace") === before;
            const caret = (inside ? body.firstChild : neighbor).firstChild;
            sel.collapse(caret, key === "Backspace" ? 0 : caret.length);
            events.length = 0;
        }
        function check(before, key) {
            const target = (key === "Backspace") === before ? body : root;
            if (events.length !== 2 || !events.every(([node, spans]) => node === target && spans))
                return "events " + events;
            if (document.body !== body || body.innerHTML !== "<p>abcdef</p>" || neighbor.isConnected ||
                !sel.isCollapsed || !body.contains(sel.anchorNode))
                return "join " + root.innerHTML;
            if (!document.execCommand("undo") || document.body !== body || root.innerHTML !== original)
                return "undo " + root.innerHTML;
            if (!document.execCommand("redo") || document.body !== body || body.innerHTML !== "<p>abcdef</p>")
                return "redo " + root.innerHTML;
            return "ok";
        }
    "#).unwrap();
    for before in [true, false] {
        for key in ["Backspace", "Delete"] {
            vm.eval(&format!("setup({before}, '{key}')")).unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(
                vm.eval(&format!("check({before}, '{key}')")).unwrap(),
                "ok",
                "{key} before body: {before}"
            );
        }
    }
    vm.eval(
        r#"
        setup(false, "Delete");
        neighbor.contentEditable = "false";
        original = root.innerHTML;
    "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "Delete", "Delete", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("root.innerHTML === original").unwrap(), "true");
}

#[test]
fn selection_inside_a_design_mode_body_focuses_the_document_editor() {
    let mut vm = new_parsed_test_vm(
        "https://design-mode-selection-focus.test/",
        "<!doctype html><body><p>abc</p></body>",
    );
    let result = vm.eval(r#"
(() => {
    const root = document.documentElement;
    const body = document.body;
    const sel = getSelection();
    const text = body.firstChild.firstChild;
    const outside = root.appendChild(document.createElement("div"));
    outside.textContent = "def";
    document.designMode = "on";
    sel.collapse(text, 1);
    if (document.activeElement !== root || sel.anchorNode !== text || sel.anchorOffset !== 1)
        return "body caret";
    const focus = [];
    document.addEventListener("focus", e => focus.push(e.target), true);
    sel.collapse(outside.firstChild, 2);
    sel.setBaseAndExtent(text, 2, text, 1);
    if (focus.length || document.activeElement !== root || sel.toString() !== "b" || sel.anchorOffset !== 2)
        return "moving across the body";
    body.focus();
    focus.length = 0;
    sel.collapse(text, 1);
    sel.setBaseAndExtent(text, 0, text, 2);
    if (focus.length || document.activeElement !== body || sel.toString() !== "ab")
        return "explicitly focused body";
    sel.collapse(outside.firstChild, 0);
    if (document.activeElement !== root)
        return "outside the focused body";
    body.contentEditable = "true";
    sel.collapse(text, 1);
    if (document.activeElement !== body || sel.anchorNode !== text || sel.anchorOffset !== 1)
        return "explicit body editor";
    return "ok";
})()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_in_an_unfocused_frame_does_not_move_keyboard_focus() {
    let mut vm = new_storage_page_task_executor_test_vm("https://selection-frame.test/");
    let result = vm
        .eval(
            r##"
(() => {
  document.body.innerHTML = "<button>outside</button><iframe></iframe>";
  const button = document.querySelector("button");
  const frame = document.querySelector("iframe");
  const doc = frame.contentDocument;
  doc.body.innerHTML = "<div contenteditable>one</div><div contenteditable>two</div>";
  const [a, b] = doc.body.children;
  const selection = doc.getSelection();
  button.focus();
  selection.collapse(a.firstChild, 1);
  selection.setBaseAndExtent(b.firstChild, 0, b.firstChild, 2);
  if (document.activeElement !== button || doc.activeElement !== doc.body ||
      selection.toString() !== "tw") return "unfocused frame";

  a.focus();
  selection.selectAllChildren(b);
  return document.activeElement === frame && doc.activeElement === b &&
    selection.toString() === "two" ? "ok" : "focused frame";
})()
"##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_range_focuses_the_editing_host_of_its_anchor() {
    let mut vm = new_parsed_test_vm(
        "https://selection-editing-host.test/",
        "<!doctype html><body><div id=outer contenteditable>xy<div contenteditable=false><div id=inner contenteditable=plaintext-only><p>abc</p></div></div></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const outer = document.querySelector("#outer");
  const inner = document.querySelector("#inner");
  const text = inner.firstChild.firstChild;
  const sel = getSelection();
  const focus = [];
  inner.addEventListener("focus", () => focus.push(sel.getRangeAt(0)));
  outer.focus();
  const range = document.createRange();
  range.setStart(text, 1);
  range.setEnd(text, 2);
  sel.removeAllRanges();
  sel.addRange(range);
  if (document.activeElement !== inner || focus[0] !== range ||
      sel.getRangeAt(0) !== range || sel.toString() !== "b")
    return "added range";

  const ignored = document.createRange();
  ignored.selectNodeContents(outer.firstChild);
  sel.addRange(ignored);
  if (document.activeElement !== inner || sel.getRangeAt(0) !== range)
    return "ignored range";

  sel.setBaseAndExtent(outer.firstChild, 0, text, 1);
  if (document.activeElement !== outer || sel.focusNode !== text)
    return "forward anchor";
  sel.setBaseAndExtent(text, 1, outer.firstChild, 0);
  if (document.activeElement !== inner || sel.anchorNode !== text ||
      sel.focusNode !== outer.firstChild || sel.direction !== "backward")
    return "backward anchor";

  sel.collapseToStart();
  if (document.activeElement !== outer) return "start";
  sel.extend(text, 2);
  if (document.activeElement !== outer) return "extended anchor";
  sel.collapseToEnd();
  if (document.activeElement !== inner || sel.anchorOffset !== 2) return "end";

  outer.focus();
  inner.addEventListener("focus", () => sel.collapse(text, 3), {once: true});
  sel.selectAllChildren(inner.firstChild);
  if (document.activeElement !== inner || !sel.isCollapsed ||
      sel.anchorNode !== text || sel.anchorOffset !== 3)
    return "focus listener changed selection";
  return "ok";
})()
"##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[cfg(feature = "devtools")]
#[test]
fn selection_add_range_routes_enter_to_the_nested_editor() {
    let mut vm = new_parsed_test_vm(
        "https://selection-enter.test/",
        "<!doctype html><body><div id=outer contenteditable>xy<div contenteditable=false><div id=inner contenteditable=plaintext-only><p>abc</p></div></div></div>",
    );
    vm.eval(r##"
        const outer = document.querySelector("#outer");
        const inner = document.querySelector("#inner");
        const text = inner.firstChild.firstChild;
        outer.focus();
        const range = document.createRange();
        range.setStart(text, 1);
        range.setEnd(text, 2);
        getSelection().removeAllRanges();
        getSelection().addRange(range);
        const events = [];
        outer.addEventListener("beforeinput", event => events.push(event.target.id, event.inputType));
    "##).unwrap();
    vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("[...events, inner.innerHTML].join('|')").unwrap(),
        "inner|insertLineBreak|<p>a<br>c</p>"
    );
}

#[test]
fn selection_collapse_focuses_contenteditable_editing_host() {
    let mut vm = new_storage_test_vm("https://selection-contenteditable-collapse.test/");

    let result = vm
        .eval(
            r##"
(() => {
  const button = document.createElement("button");
  const host1 = document.createElement("div");
  const host2 = document.createElement("div");
  const host3 = document.createElement("div");
  const nonEditable = document.createElement("div");
  const host4 = document.createElement("div");
  const container = document.createElement("div");
  host1.contentEditable = "true";
  host2.contentEditable = "true";
  host3.contentEditable = "true";
  nonEditable.contentEditable = "false";
  host4.contentEditable = "true";
  nonEditable.appendChild(host4);
  host3.appendChild(nonEditable);
  container.append(button, host1, host2, host3);
  (document.body || document.documentElement || document).appendChild(container);

  function clearFocus() {
    button.focus();
  }

  function probe(first, second) {
    clearFocus();
    const selection = getSelection();
    selection.collapse(first, 0);
    const firstActive = document.activeElement;
    selection.collapse(second, 0);
    return [
      firstActive === first,
      document.activeElement === second,
      selection.anchorNode === second,
      selection.anchorOffset,
      selection.focusNode === second,
      selection.focusOffset
    ].join(":");
  }

  return [
    probe(host1, host2),
    probe(host4, host3),
    probe(host3, host4)
  ].join("|");
})()
"##,
        )
        .expect("contenteditable collapse focus probe should evaluate");

    assert_eq!(
        result,
        "true:true:true:0:true:0|true:true:true:0:true:0|true:true:true:0:true:0"
    );
}
#[test]
fn editable_character_moves_preserve_utf16_cluster_boundaries() {
    let mut vm = new_storage_html_test_vm("https://selection-grapheme-offsets.test/");
    let result = vm.eval(r##"
        (() => {
            const host = document.body.appendChild(document.createElement('div'));
            host.contentEditable = 'true';
            host.textContent = 'a😀e\u0301👨‍👩‍👧‍👦b';
            host.focus();
            const sel = getSelection();
            const text = host.firstChild;
            sel.collapse(text, 0);
            for (const end of [1, 3, 5, 16, 17]) {
              sel.modify('move','forward','character');
              if (sel.focusNode !== text || sel.focusOffset !== end) return 'forward ' + end;
            }
            for (const end of [16, 5, 3, 1, 0]) {
              sel.modify('extend','backward','character');
              if (sel.focusOffset !== end || sel.anchorOffset !== text.length) return 'backward ' + end;
            }
            return sel.toString() === text.data ? 'ok' : 'range';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_modify_extend_word_updates_focus_and_associated_range() {
    let mut vm = new_storage_test_vm("https://selection-modify-extend-word.test/");

    let result = vm
        .eval(
            r##"
(() => {
  const middleLine = document.createElement("p");
  middleLine.textContent = "middle line";
  (document.body || document.documentElement || document).appendChild(middleLine);
  const text = middleLine.firstChild;
  const selection = getSelection();

  selection.collapse(text, "mid".length);
  selection.modify("extend", "backward", "word");
  const backward = selection.getRangeAt(0);
  const backwardResult = [
    selection.anchorNode === text,
    selection.anchorOffset,
    selection.focusNode === text,
    selection.focusOffset,
    backward.startContainer === text,
    backward.startOffset,
    backward.endContainer === text,
    backward.endOffset
  ].join(":");

  selection.collapse(text, "middle li".length);
  selection.modify("extend", "forward", "word");
  const forward = selection.getRangeAt(0);
  const forwardResult = [
    selection.anchorNode === text,
    selection.anchorOffset,
    selection.focusNode === text,
    selection.focusOffset,
    forward.startContainer === text,
    forward.startOffset,
    forward.endContainer === text,
    forward.endOffset
  ].join(":");

  return `${backwardResult}|${forwardResult}`;
})()
"##,
        )
        .expect("Selection.modify extend word probe should evaluate");

    assert_eq!(
        result,
        "true:3:true:0:true:0:true:3|true:9:true:11:true:9:true:11"
    );
}
#[test]
fn selection_modify_steps_through_visible_table_text_in_both_directions() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-table.test/",
        "<!doctype html><div></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const s = getSelection();
  box.innerHTML = `<p>before</p>
    <table>
      <colgroup>
        <col><col>
      </colgroup>
      <tr><td>one</td><td>two</td></tr>
    </table>
    <p>after</p>`;
  const [before, one, two, after] = Array.from(box.querySelectorAll("p, td"), el => el.firstChild);
  for (const editable of [false, true]) {
    box.contentEditable = editable;
    for (const direction of ["forward", "backward"]) {
      const forward = direction === "forward";
      const start = forward ? before : after;
      const end = forward ? after : before;
      for (const unit of ["word", "character"]) {
        s.collapse(start, forward ? start.length : 0);
        const stops = [];
        for (let i = 0; i < 12; ++i) {
          s.modify("move", direction, unit);
          const node = s.focusNode;
          if (!s.isCollapsed || ![one, two, end].includes(node))
            return [editable, direction, unit, node.nodeName, node.data, s.focusOffset].join(":");
          stops.push(node.data + s.focusOffset);
          if (node === end) break;
        }
        const cells = unit === "word" ? [0, 3] : [0, 1, 2, 3];
        const expected = [one, two].flatMap(node => cells.map(i => node.data + i));
        if (!forward) expected.reverse();
        expected.push(end.data + (forward ? 0 : end.length));
        if (stops.join() !== expected.join()) return [editable, direction, unit, stops].join(":");
      }
    }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_modify_counts_a_hard_break_as_one_character_in_plain_text() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-break.test/",
        "<!doctype html><pre>one\n<br>\ntwo</pre>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const pre = document.querySelector("pre");
  const a = pre.firstChild, b = pre.lastChild;
  const s = getSelection();
  for (const forward of [true, false]) {
    const from = forward ? a : b, to = forward ? b : a;
    for (const [node, offset] of [[from, forward ? from.length : 0], [pre, forward ? 1 : 2]]) {
      s.collapse(node, offset);
      s.modify("extend", forward ? "forward" : "backward", "character");
      if (s.anchorNode !== node || s.anchorOffset !== offset ||
          s.focusNode !== to || s.focusOffset !== (forward ? 0 : to.length))
        return [forward, node.nodeName, s.focusNode.nodeName, s.focusOffset].join(":");
    }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_modify_word_crosses_inline_runs_and_uses_utf16_offsets() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-word.test/",
        "<!doctype html><div><b>ab</b><span hidden>skip</span><i>cd   𐐀x</i><br>tail</div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div"), s = getSelection();
  const first = host.firstChild.firstChild, second = host.querySelector("i").firstChild;
  const tail = host.lastChild;
  for (const editable of [false, true]) {
    host.contentEditable = editable;
    s.collapse(first, 0);
    for (const [dir, node, offset] of [
      ["right", second, 2], ["right", second, 8], ["right", tail, 0],
      ["left", second, 8], ["left", second, 5], ["left", first, 0]
    ]) {
      s.modify("extend", dir, "word");
      if (s.anchorNode !== first || s.anchorOffset !== 0 ||
          s.focusNode !== node || s.focusOffset !== offset)
        return [editable, dir, s.focusNode.data, s.focusOffset, node.data, offset].join(":");
    }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_modify_word_stops_at_hangul_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-hangul.test/",
        "<!doctype html><div></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  for (const editable of [false, true]) {
    host.contentEditable = editable;
    for (const [text, edge] of [
      ["희진DJ", 2], ["DJ희진", 2], ["한국123", 2], ["한X", 3],
      ["e\u0301한", 2], ["한\u0301e", 2], ["𐐀가", 2], ["한\ud800", 1]
    ]) {
      host.textContent = text;
      const node = host.firstChild;
      for (const forward of [true, false]) {
        selection.collapse(node, forward ? 0 : node.length);
        selection.modify("move", forward ? "forward" : "backward", "word");
        if (selection.focusNode !== node || selection.focusOffset !== edge)
          return [text, forward, edge, selection.focusOffset].join(":");
      }
    }
    host.innerHTML = "<b>한</b>국<i>DJ</i>";
    const a = host.firstChild.firstChild, b = host.childNodes[1], c = host.lastChild.firstChild;
    selection.collapse(a, 0);
    selection.modify("extend", "forward", "word");
    if (selection.focusNode !== b || selection.focusOffset !== 1 || selection.toString() !== "한국")
      return "forward over split word";
    selection.collapse(c, 2);
    selection.modify("extend", "backward", "word");
    if (selection.focusNode !== c || selection.focusOffset !== 0 || selection.toString() !== "DJ")
      return "backward over split word";
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_modify_move_line_and_paragraph_collapses_selection_to_adjacent_text() {
    let mut vm = new_storage_test_vm("https://selection-modify-line-paragraph.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  host.innerHTML = "text1<br>text2";
  (document.body || document.documentElement || document).appendChild(host);
  host.focus();

  const first = host.childNodes[0];
  const second = host.childNodes[2];
  const selection = getSelection();

  function label(node) {
    if (node === first) return "first";
    if (node === second) return "second";
    return "other";
  }

  function probe(start, anchorOffset, focusOffset, direction, granularity) {
    selection.setBaseAndExtent(start, anchorOffset, start, focusOffset);
    selection.modify("move", direction, granularity);
    return [
      direction,
      granularity,
      selection.isCollapsed,
      label(selection.focusNode),
      selection.focusOffset,
      label(selection.anchorNode),
      selection.anchorOffset
    ].join(":");
  }

  return [
    probe(second, 0, 5, "backward", "line"),
    probe(second, 5, 0, "backward", "paragraph"),
    probe(first, 0, 5, "forward", "line"),
    probe(first, 5, 0, "forward", "paragraph")
  ].join("|");
})()
"#,
        )
        .expect("Selection.modify line/paragraph move probe should evaluate");

    assert_eq!(
        result,
        "backward:line:true:first:5:first:5|backward:paragraph:true:first:0:first:0|forward:line:true:second:5:second:5|forward:paragraph:true:second:0:second:0"
    );
}
#[test]
fn exec_command_select_all_uses_the_focused_control_in_its_document() {
    let mut vm = new_parsed_test_vm(
        "https://select-all-controls.test/",
        "<!doctype html><div contenteditable>left<input><textarea readonly></textarea>right</div><input type=password>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          let inputs = 0;
          document.oninput = () => ++inputs;
          const unexpected = () => { throw new Error("author method invoked"); };
          document.getSelection = unexpected;
          getSelection().selectAllChildren = unexpected;
          const fields = document.querySelectorAll("input,textarea");
          for (const field of fields) {
            field.select = field.setSelectionRange = unexpected;
            field.value = "a😀b";
            field.focus();
            field.selectionStart = 1;
            field.selectionEnd = 3;
            if (!document.queryCommandEnabled("selectAll") ||
                !document.execCommand("selectAll") || !document.execCommand("selectAll") ||
                field.selectionStart !== 0 || field.selectionEnd !== 4 ||
                document.activeElement !== field || field.value !== "a😀b") return false;
          }
          const host = document.querySelector("div");
          host.focus();
          if (!document.execCommand("selectAll")) return false;
          const range = getSelection().getRangeAt(0);
          return range.startContainer === host && range.startOffset === 0 &&
            range.endContainer === host && range.endOffset === host.childNodes.length && !inputs;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn exec_command_select_all_ignores_focus_in_other_documents() {
    let mut vm = new_parsed_test_vm(
        "https://select-all-documents.test/",
        "<!doctype html><div contenteditable>parent</div>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const frame = document.body.appendChild(document.createElement("iframe"));
          const child = frame.contentDocument;
          const root = child.documentElement || child.appendChild(child.createElement("html"));
          const body = child.body || root.appendChild(child.createElement("body"));
          body.innerHTML = "<p>before</p><input value=abc><p>after</p>";
          const parentHost = document.querySelector("div");
          const selectBody = doc => {
            if (!doc.execCommand("selectAll")) return false;
            const range = doc.getSelection().getRangeAt(0);
            return range.startContainer === doc.body && range.startOffset === 0 &&
              range.endContainer === doc.body && range.endOffset === doc.body.childNodes.length;
          };
          parentHost.focus();
          if (!selectBody(child)) return false;
          const field = body.querySelector("input");
          field.focus();
          field.setSelectionRange(1, 2);
          return selectBody(document) && field.selectionStart === 1 && field.selectionEnd === 2;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn selection_modify_leaves_a_caret_outside_the_focused_editor_alone() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-focus.test/",
        "<!doctype html><p><span>abc</span>def</p><div contenteditable>editor</div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const text = document.querySelector("span").firstChild;
  const s = getSelection();
  editor.focus();
  s.collapse(text, 3);
  const range = s.getRangeAt(0);
  for (const [action, direction] of [["extend", "right"], ["move", "backward"]]) {
    s.modify(action, direction, "character");
    if (document.activeElement !== editor || s.getRangeAt(0) !== range ||
        !s.isCollapsed || s.focusNode !== text || s.focusOffset !== 3) {
      throw new Error(action + " changed the selection outside the focused editor");
    }
  }
  editor.blur();
  s.modify("move", "backward", "character");
  return s.focusNode === text && s.focusOffset === 2;
})()
"#,
        )
        .expect("outside movement should resume when the editor loses focus");
    assert_eq!(result, "true");
}

#[test]
fn selection_modify_moves_by_paragraph_across_inline_and_editing_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-paragraph.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body.appendChild(document.createElement("div"));
  host.style.fontFamily = "monospace";
  host.innerHTML = "<p>abcd</p>\n  <p><b>ef</b><i>gh</i></p>";
  const first = host.firstChild.firstChild;
  const last = host.querySelector("i").firstChild;
  const s = getSelection();
  function move(from, offset, direction, to, expected) {
    s.collapse(from, offset);
    s.modify("move", direction, "paragraph");
    if (!s.isCollapsed || s.focusNode !== to || s.focusOffset !== expected) {
      throw new Error(direction + " got " + s.focusNode.nodeValue + ":" + s.focusOffset);
    }
  }
  for (const editable of [false, true]) {
    host.contentEditable = editable;
    if (editable) host.focus();
    move(first, 3, "forward", last, 1);
    move(last, 1, "backward", first, 3);
  }
  host.innerHTML = "<p>abcdef</p><p>a<b>cd</b> ef</p>";
  move(host.lastChild.lastChild, 3, "backward", host.firstChild.firstChild, 6);
  host.innerHTML = "<p>abcdef</p><p>a <b>cd</b> <i>ef</i></p>";
  move(host.firstChild.firstChild, 5, "forward", host.lastChild.childNodes[2], 1);
  host.innerHTML = "<p>a\u0301cd</p><p><i>q</i>ab</p>";
  move(host.lastChild.firstChild.firstChild, 1, "backward", host.firstChild.firstChild, 2);
  host.innerHTML = "<p>P1</p>\n  <p>Line <span contenteditable=false>link</span> <b>end</b></p>";
  const link = host.querySelector("span");
  const end = host.querySelector("b").firstChild;
  for (const editable of [false, true]) {
    link.contentEditable = editable;
    move(end, 3, "backward", host.firstChild.firstChild, 2);
  }
  return "ok";
})()
"#,
        )
        .expect("paragraph movement should retain a column across inline runs");
    assert_eq!(result, "ok");
}

#[test]
fn selection_modify_paragraph_boundary_distinguishes_moving_from_extending() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-paragraph-boundary.test/",
        "<!doctype html><body><div contenteditable>first<br>this <a contenteditable=false>link</a> after<br>last</div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  host.focus();
  const before = host.childNodes[2], after = host.childNodes[4];
  const s = getSelection();
  s.collapse(after, after.length);
  s.modify("move", "backward", "paragraphboundary");
  if (s.focusNode !== before || s.focusOffset !== 0) return "wrong start";
  s.modify("move", "forward", "paragraphboundary");
  if (s.focusNode !== after || s.focusOffset !== after.length) return "wrong end";
  s.modify("extend", "backward", "paragraphboundary");
  if (s.anchorNode !== after || s.anchorOffset !== after.length) return "anchor moved";
  if (s.focusNode !== after || s.focusOffset !== 0) return "extended into link";
  host.querySelector("a").contentEditable = true;
  s.collapse(after, after.length);
  s.modify("extend", "backward", "paragraphboundary");
  if (s.focusNode !== before || s.focusOffset !== 0) return "did not cross editable link";
  return "ok";
})()
"#,
        )
        .expect("paragraph boundaries should stop at hard breaks");
    assert_eq!(result, "ok");
}

#[test]
fn selection_modify_stops_at_hard_lines_and_empty_paragraphs() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-lines.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "plaintext-only";
  host.innerHTML = "<p>a<b>bc</b><br>def</p><p><i><br></i></p><p>ghi</p>";
  document.body.appendChild(host);
  host.focus();
  const first = host.firstChild;
  const bold = first.querySelector("b").firstChild;
  const blank = host.querySelector("i");
  const last = host.lastChild.firstChild;
  const s = getSelection();
  let step = 0;
  function check(container, offset) {
    step++;
    if (s.focusNode !== container || s.focusOffset !== offset) {
      throw new Error("step " + step + " got " + s.focusNode.nodeName + ":" + s.focusOffset);
    }
  }

  s.collapse(bold, 1);
  s.modify("extend", "backward", "lineboundary");
  check(first.firstChild, 0);
  if (s.anchorNode !== bold || s.anchorOffset !== 1) return "anchor moved";
  s.modify("move", "forward", "lineboundary");
  check(bold, 2);
  if (!s.isCollapsed) return "range did not collapse";

  s.collapse(bold, 1);
  s.modify("move", "forward", "Line");
  check(first.lastChild, 2);
  s.modify("move", "forward", "Line");
  check(blank, 0);
  s.collapse(blank, 0);
  s.modify("move", "forward", "Line");
  check(last, 0);
  s.modify("move", "backward", "Line");
  check(blank, 0);
  s.modify("move", "backward", "Line");
  check(first.lastChild, 0);

  host.style.fontFamily = "monospace";
  host.innerHTML = "<p>a\u0301x</p><p>ab</p>";
  s.collapse(host.firstChild.firstChild, 2);
  s.modify("move", "forward", "line");
  check(host.lastChild.firstChild, 1);
  s.modify("move", "backward", "line");
  check(host.firstChild.firstChild, 2);

  host.style.whiteSpace = "normal";
  host.innerHTML = "\n      ab  c<br>   de    f\n  ";
  s.setBaseAndExtent(host.firstChild, 12, host.firstChild, 7);
  s.modify("move", "forward", "line");
  check(host.lastChild, 3);
  s.setBaseAndExtent(host.firstChild, 7, host.firstChild, 12);
  s.modify("move", "forward", "line");
  check(host.lastChild, 10);
  s.modify("move", "backward", "line");
  check(host.firstChild, 12);

  host.style.whiteSpace = "pre";
  host.textContent = "ab\ncd";
  s.collapse(host.firstChild, 1);
  s.modify("move", "forward", "line");
  check(host.firstChild, 4);
  s.modify("move", "backward", "line");
  check(host.firstChild, 1);
  return "ok";
})()
"#,
        )
        .expect("Selection.modify should follow hard lines");
    assert_eq!(result, "ok");
}

#[test]
fn selection_modify_steps_over_visible_characters_across_inline_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-inline.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  host.focus();
  const s = getSelection();
  const out = [];
  for (const [left, right] of [["abc", "def"], ["abc  ", "def"], ["abc ", " def"], ["abc", "  def"]]) {
    host.innerHTML = "<b>" + left + "</b><i>" + right + "</i>";
    const a = host.firstChild.firstChild;
    const b = host.lastChild.firstChild;
    s.collapse(a, 3);
    const step = direction => {
      s.modify("move", direction, "character");
      return (s.focusNode === a ? "a" : s.focusNode === b ? "b" : "?") + s.focusOffset;
    };
    out.push(step("right"), step("right"));
    s.collapse(b, right.indexOf("d"));
    out.push(step("left"), step("left"));
  }
  host.style.whiteSpace = "pre";
  host.innerHTML = "<b>a</b><i>  😊e\u0301</i>";
  s.collapse(host.firstChild.firstChild, 1);
  for (let i = 0; i < 4; i++) {
    s.modify("extend", "forward", "character");
    out.push(s.focusOffset);
  }
  out.push(s.toString() === host.lastChild.textContent);
  return out.join(" ");
})()
"#).unwrap();
    assert_eq!(
        result,
        "b1 b2 a2 a1 a4 b1 a3 a2 a4 b2 a3 a2 b1 b3 b0 a2 1 2 4 6 true"
    );
}

#[test]
fn selection_modify_line_boundaries_distinguish_visual_and_logical_directions() {
    let mut vm = new_parsed_test_vm(
        "https://selection-line-direction.test/",
        "<!doctype html><p dir=rtl>abc def</p>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const p = document.querySelector("p");
  const s = getSelection();
  const offsets = [];
  for (const direction of ["left", "right", "forward", "backward"]) {
    s.collapse(p.firstChild, 3);
    s.modify("extend", direction, "lineboundary");
    if (s.anchorNode !== p.firstChild || s.anchorOffset !== 3 || s.focusNode !== p.firstChild)
      return "unexpected endpoint";
    offsets.push(s.focusOffset);
  }
  p.dir = "ltr";
  s.collapse(p, 0);
  s.modify("move", "right", "lineboundary");
  offsets.push(s.focusOffset);
  return offsets.join(" ");
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "7 0 7 0 7");
}

#[test]
fn selection_modify_plaintext_resolves_each_hard_line_independently() {
    let mut vm = new_parsed_test_vm(
        "https://selection-plaintext.test/",
        "<!doctype html><div contenteditable dir=ltr style='unicode-bidi:plaintext'>abc<br>12 אבג</div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const s = getSelection();
  const offsets = [];
  for (const node of [host.firstChild, host.lastChild]) {
    for (const direction of ["left", "right"]) {
      s.collapse(node, 1);
      s.modify("move", direction, "lineboundary");
      if (!s.isCollapsed || s.focusNode !== node) return "crossed the break";
      offsets.push(s.focusOffset);
    }
  }
  return offsets.join(" ");
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "0 3 6 0");
}

#[test]
fn selection_modify_visual_characters_follow_bidi_runs_and_keep_the_logical_anchor() {
    let mut vm = new_parsed_test_vm(
        "https://selection-modify-bidi.test/",
        "<!doctype html><div dir=ltr></div><p dir=auto>אבג abc</p>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  host.innerHTML = "<span>a </span><b>א\u05b7😊ב</b> z";
  const a = host.firstChild.firstChild;
  const b = host.children[1].firstChild;
  const s = getSelection();
  const out = [];
  const step = (alter, direction) => {
    s.modify(alter, direction, "character");
    out.push(s.focusNode.parentNode.localName + s.focusOffset);
  };
  s.collapse(a, 2);
  step("extend", "right");
  step("extend", "right");
  out.push(s.anchorNode === a && s.anchorOffset === 2 && s.toString() === "א\u05b7");
  step("extend", "left");
  step("extend", "left");
  out.push(s.isCollapsed);
  s.collapse(b, 2);
  step("move", "forward");
  step("move", "right");
  s.collapse(document.querySelector("p").firstChild, 6);
  step("move", "right");
  step("move", "right");
  step("move", "left");
  step("move", "left");
  return out.join(" ");
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "b4 b2 true b4 span2 true b4 b2 p4 p3 p4 p6");
}

#[test]
fn selection_modify_skips_contenteditable_false_islands() {
    let mut vm = new_storage_test_vm("https://selection-modify-non-editable.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  host.innerHTML =
    " <span contenteditable=false>non-editable</span>editable<span contenteditable=false>non-editable</span> ";
  (document.body || document.documentElement || document).appendChild(host);
  host.focus();

  const preceding = host.firstChild;
  const middle = host.querySelector("span").nextSibling;
  const trailing = host.lastChild;
  const selection = getSelection();

  function label(node) {
    if (node === preceding) return "preceding";
    if (node === middle) return "middle";
    if (node === trailing) return "trailing";
    if (node === host) return "host";
    return "other";
  }

  function probe(node, offset, direction, selectAllFirst) {
    if (selectAllFirst) {
      selection.selectAllChildren(host);
    }
    selection.collapse(node, offset);
    selection.modify("move", direction, "character");
    const range = selection.getRangeAt(0);
    return [
      direction,
      selectAllFirst ? "after-selectAll" : "direct",
      label(range.startContainer),
      range.startOffset,
      label(range.endContainer),
      range.endOffset
    ].join(":");
  }

  const out = [];
  for (const selectAllFirst of [false, true]) {
    for (const direction of ["forward", "right"]) {
      out.push(probe(preceding, preceding.length, direction, selectAllFirst));
      out.push(probe(middle, middle.length, direction, selectAllFirst));
    }
    for (const direction of ["backward", "left"]) {
      out.push(probe(middle, 0, direction, selectAllFirst));
      out.push(probe(trailing, 0, direction, selectAllFirst));
    }
  }
  return out.join("|");
})()
"#,
        )
        .expect("Selection.modify non-editable island probe should evaluate");

    assert_eq!(
        result,
        "forward:direct:middle:0:middle:0|forward:direct:trailing:0:trailing:0|right:direct:middle:0:middle:0|right:direct:trailing:0:trailing:0|backward:direct:preceding:1:preceding:1|backward:direct:middle:8:middle:8|left:direct:preceding:1:preceding:1|left:direct:middle:8:middle:8|forward:after-selectAll:middle:0:middle:0|forward:after-selectAll:trailing:0:trailing:0|right:after-selectAll:middle:0:middle:0|right:after-selectAll:trailing:0:trailing:0|backward:after-selectAll:preceding:1:preceding:1|backward:after-selectAll:middle:8:middle:8|left:after-selectAll:preceding:1:preceding:1|left:after-selectAll:middle:8:middle:8"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn select_all_start_in_shadow_tree_is_cancelable_at_the_host() {
    for mode in ["open", "closed"] {
        let mut vm = new_parsed_test_vm(
            "https://select-all-shadow.test/",
            &format!("<!doctype html><p>outside</p><div data-mode={mode}></div>"),
        );
        vm.eval(
            r#"
            document.designMode = "on";
            const host = document.querySelector("div");
            const root = host.attachShadow({mode: host.getAttribute("data-mode")});
            root.innerHTML = "<span>first</span><p tabindex=0>last</p>";
            const p = root.lastChild, sel = getSelection();
            p.focus();
            sel.collapse(p.firstChild, 1);
            let starts = 0;
            host.addEventListener("selectstart", event => {
              if (event.target === host && ++starts === 1) event.preventDefault();
            });
            "#,
        )
        .unwrap();
        vm.dispatch_key_event("keydown", "a", "KeyA", "", 2, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("starts === 1 && sel.isCollapsed && sel.anchorNode === p.firstChild && sel.anchorOffset === 1").unwrap(),
            "true",
            "{mode}"
        );
        vm.dispatch_key_event("keydown", "a", "KeyA", "", 2, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("starts === 2 && sel.anchorNode === root && sel.anchorOffset === 0 && sel.focusNode === root && sel.focusOffset === 2").unwrap(),
            "true",
            "{mode}"
        );
    }
}

#[test]
fn exec_command_select_all_uses_the_shadow_selection_not_focus_alone() {
    let mut vm = new_parsed_test_vm(
        "https://select-all-shadow-scope.test/",
        "<!doctype html><p>outside</p><div></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        const root = host.attachShadow({mode:"open"});
        root.innerHTML = "<p tabindex=0>inside</p><div contenteditable>edit</div><input value=abc>";
        const [p, editor, input] = root.children;
        const sel = getSelection();
        const select = () => document.execCommand("selectAll");
        const covers = node => sel.anchorNode === node && sel.anchorOffset === 0 &&
          sel.focusNode === node && sel.focusOffset === node.childNodes.length;
        p.focus();
        sel.collapse(document.querySelector("p").firstChild, 1);
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("select() && covers(document.body)").unwrap(),
        "true"
    );
    vm.eval("p.focus(); sel.collapse(p.firstChild, 1)").unwrap();
    assert_eq!(vm.eval("select() && covers(root)").unwrap(), "true");
    vm.eval("editor.focus(); sel.collapse(editor.firstChild, 1)")
        .unwrap();
    assert_eq!(vm.eval("select() && covers(editor)").unwrap(), "true");
    vm.eval("input.focus(); input.setSelectionRange(1, 1)")
        .unwrap();
    assert_eq!(
        vm.eval("select() && input.selectionStart === 0 && input.selectionEnd === 3")
            .unwrap(),
        "true"
    );
}

#[test]
fn exec_command_deletes_one_scalar_from_a_collapsed_text_caret() {
    let mut vm = new_storage_html_test_vm("https://editable-caret-delete.test/");
    let result = vm.eval(r##"
        (() => {
            const host = document.body.appendChild(document.createElement('div'));
            host.contentEditable = 'true';
            host.focus();
            const selection = getSelection();
            const events = [];
            host.onbeforeinput = () => events.push('before');
            host.oninput = e => events.push([e.target === host, e.inputType, e.data === null].join('/'));
            for (const [command, offset] of [['delete',3], ['forwardDelete',1]]) {
              host.textContent = 'a\u{1f4d5}b';
              selection.collapse(host.firstChild, offset);
              if (!document.execCommand(command)) return command;
              if (host.textContent !== 'ab' || selection.focusNode !== host.firstChild ||
                  selection.focusOffset !== 1 || !selection.isCollapsed) return 'caret';
            }
            return events.join(',') === 'true/deleteContentBackward/true,true/deleteContentForward/true' ? 'ok' : events.join(',');
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_delete_uses_the_native_caret_and_reports_actual_edits() {
    let mut vm = new_storage_test_vm("https://exec-command-delete-native-selection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.createElement("div");
  editor.contentEditable = "true";
  editor.textContent = "A👩‍👧 BC";
  (document.body || document.documentElement || document).append(editor);
  editor.focus();
  const text = editor.firstChild;
  const selection = getSelection();
  const events = [];
  editor.addEventListener("beforeinput", event => events.push(event.type));
  editor.addEventListener("input", event => events.push([event.inputType, event.data]));

  document.getSelection = () => { throw new Error("overridden document selection"); };
  selection.deleteFromDocument = () => { throw new Error("overridden selection deletion"); };
  selection.collapse(text, "A👩‍👧".length);
  const returned = [document.execCommand("delete")];
  const carets = [selection.anchorOffset];
  returned.push(document.execCommand("forwardDelete"));
  carets.push(selection.anchorOffset);
  selection.setBaseAndExtent(text, 2, text, 1);
  returned.push(document.execCommand("delete"));
  carets.push(selection.anchorOffset);
  selection.collapse(text, 0);
  returned.push(document.execCommand("delete"));
  return JSON.stringify([editor.textContent, returned, carets, events]);
})()
"#,
        )
        .expect("native deletion should use the recorded selection");
    assert_eq!(
        result,
        r#"["AC",[true,true,true,true],[1,1,1],[["deleteContentBackward",null],["deleteContentForward",null],["deleteContentBackward",null]]]"#
    );
}

#[test]
fn exec_command_replacement_preserves_typing_style_across_inline_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://replacement-typing.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  document.execCommand("styleWithCSS", false, "false");
  document.execCommand("defaultParagraphSeparator", false, "div");
  for (const command of ["delete", "forwardDelete", "insertParagraph"]) {
    for (const [mode, prefix] of [["element", ""], ["text", ""], ["backward", ""],
                                  ["hidden", "<img hidden>"], ["image", "<img>"]]) {
      host.innerHTML = "<div>abc<b>" + prefix + "<i>def</i></b>ghi</div>";
      host.focus();
      const block = host.firstChild;
      if (mode === "text")
        selection.setBaseAndExtent(block.firstChild, 3, block.querySelector("i").firstChild, 3);
      else if (mode === "backward")
        selection.setBaseAndExtent(block.lastChild, 1, block, 1);
      else
        selection.setBaseAndExtent(block, 1, block, 2);

      const styled = mode !== "image";
      if (!document.execCommand(command) || !selection.isCollapsed
          || document.queryCommandState("bold") !== styled
          || document.queryCommandState("italic") !== styled)
        return command + " " + mode + " caret: " + host.innerHTML;
      const split = command === "insertParagraph" ? "</div><div>" : "";
      const suffix = mode === "backward" ? "hi" : "ghi";
      const typed = styled ? "<b><i>xy</i></b>" : "xy";
      if (host.innerHTML !== "<div>abc" + split + suffix + "</div>"
          || !document.execCommand("insertText", false, "x")
          || !document.execCommand("insertText", false, "y")
          || host.innerHTML !== "<div>abc" + split + typed + suffix + "</div>")
        return command + " " + mode + " typing: " + host.innerHTML;
    }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_delete_leaves_typing_outside_partially_selected_formatting() {
    let mut vm = new_parsed_test_vm(
        "https://partial-deletion.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  function replace(markup, from, to) {
    host.innerHTML = "abc<b>" + markup + "</b>ghi";
    host.focus();
    const text = (host.querySelector("i") || host.querySelector("b")).firstChild;
    getSelection().setBaseAndExtent(host.firstChild, from, text, to);
    return document.execCommand("delete") && !document.queryCommandState("bold")
        && document.execCommand("insertText", false, "x") && host.innerHTML;
  }
  return [replace("def", 3, 2), replace("def", 2, 3),
          replace("d<i>ef</i>", 3, 1), replace("<i>def</i>q", 3, 3)].join("|");
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "abcx<b>f</b>ghi|abxghi|abcx<b><i>f</i></b>ghi|abc<i>x</i><b>q</b>ghi"
    );
}

#[test]
fn exec_command_delete_keeps_plaintext_line_formatting() {
    let mut vm = new_parsed_test_vm(
        "https://plaintext-empty-line.test/",
        "<!doctype html><div contenteditable='plaintext-only'></div>",
    );
    vm.eval(
        r#"
      const editor = document.querySelector("div");
      editor.focus();
      const selection = getSelection();
      function clearLine(html, tag, command, from, to) {
        editor.innerHTML = html;
        const text = editor.querySelector(tag).firstChild;
        selection.setBaseAndExtent(text, from, text, to);
        if (!document.execCommand(command)) throw new Error(command);
        return editor.innerHTML;
      }
    "#,
    )
    .unwrap();
    for (command, from, to) in [("delete", 1, 0), ("delete", 1, 1), ("forwardDelete", 0, 0)] {
        let html = "<p><strong><i>A</i></strong></p><p>B</p>";
        let setup = format!("clearLine('{html}', 'i', '{command}', {from}, {to})");
        assert_eq!(
            vm.eval(&setup).unwrap(),
            "<p><strong><i><br></i></strong></p><p>B</p>",
            "{setup}"
        );
        assert_eq!(
            vm.eval(
                r#"
            selection.modify("move", "forward", "line");
            selection.modify("move", "backward", "line");
            document.execCommand("insertText", false, "x");
            editor.innerHTML
        "#
            )
            .unwrap(),
            "<p><strong><i>x</i></strong></p><p>B</p>",
            "{setup}"
        );
        assert_eq!(
            vm.eval("document.execCommand('undo'); document.execCommand('undo'); editor.innerHTML")
                .unwrap(),
            html,
            "{setup}"
        );
    }
    assert_eq!(
        vm.eval("clearLine('<p><b>AB</b></p>', 'b', 'insertParagraph', 0, 2)")
            .unwrap(),
        "<p><b><br></b></p><p><b><br></b></p>"
    );
    assert_eq!(
        vm.eval("document.execCommand('insertText', false, 'x'); editor.innerHTML")
            .unwrap(),
        "<p><b><br></b></p><p><b>x</b></p>"
    );
    assert_eq!(
        vm.eval("clearLine('<p><b>A</b>B</p>', 'b', 'delete', 0, 1)")
            .unwrap(),
        "<p>B</p>"
    );
}

#[test]
fn exec_command_delete_prunes_empty_formatting_and_restores_typing_styles() {
    let mut vm = new_parsed_test_vm(
        "https://empty-line.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  document.execCommand("styleWithCSS", false, "false");
  for (const command of ["delete", "forwardDelete"]) {
    for (const mode of ["text", "element", "link"]) {
      host.innerHTML = mode === "link"
          ? '<p>a<a href="x"><b><i>abc</i></b></a>b</p>'
          : "<p><b><i>abc</i></b></p>";
      host.focus();
      const p = host.firstChild;
      const text = host.querySelector("i").firstChild;
      if (mode === "text") selection.setBaseAndExtent(text, 3, text, 0);
      if (mode === "element") selection.setBaseAndExtent(p, 0, p, 1);
      if (mode === "link") selection.setBaseAndExtent(p.firstChild, 1, text, 3);
      if (!document.execCommand(command) || !selection.isCollapsed || !p.isConnected
          || host.innerHTML !== (mode === "link" ? "<p>ab</p>" : "<p><br></p>")
          || !document.queryCommandState("bold") || !document.queryCommandState("italic"))
        return command + " " + mode + " deletion: " + host.innerHTML;
      if (!document.execCommand("insertText", false, "x")
          || host.innerHTML !== (mode === "link"
              ? "<p>a<b><i>x</i></b>b</p>" : "<p><b><i>x</i></b></p>"))
        return command + " " + mode + " typing: " + host.innerHTML;
    }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_delete_prunes_plain_inline_containers_that_lose_their_only_text() {
    let mut vm = new_parsed_test_vm(
        "https://delete-inline-container.test/",
        "<!doctype html><style>samp { font-size: 19px }</style><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  for (const command of ["delete", "forwardDelete"]) {
    for (const markup of ["<quasit>foo</quasit>", "<abbr>foo</abbr>", "<abbr><quasit>foo</quasit></abbr>"]) {
      host.innerHTML = "<p>" + markup + "</p>";
      host.focus();
      const p = host.firstChild;
      const text = (p.querySelector("quasit") || p.firstChild).firstChild;
      if (command === "delete") selection.setBaseAndExtent(text, 3, text, 0);
      else selection.setBaseAndExtent(text, 0, text, 3);
      if (!document.execCommand(command) || p.innerHTML !== "<br>" ||
          !selection.isCollapsed || selection.anchorNode !== p || selection.anchorOffset !== 0 ||
          !document.execCommand("insertText", false, "x") || host.innerHTML !== "<p>x</p>")
        return [command, markup, host.innerHTML].join(" ");
    }
    for (const [tag, typed] of [
      ["kbd", '<font face="monospace">x</font>'], ["var", "<i>x</i>"], ["ins", "<u>x</u>"]
    ]) {
      host.innerHTML = "<p><" + tag + ">foo</" + tag + "></p>";
      const p = host.firstChild;
      const text = p.firstChild.firstChild;
      selection.setBaseAndExtent(text, 0, text, 3);
      if (!document.execCommand(command) || p.innerHTML !== "<br>" ||
          !document.execCommand("insertText", false, "x") || p.innerHTML !== typed)
        return [command, tag, host.innerHTML].join(" ");
    }
    host.innerHTML = "<p><samp>foo</samp></p>";
    const sample = host.querySelector("samp");
    selection.setBaseAndExtent(sample.firstChild, 0, sample.firstChild, 3);
    if (!document.execCommand(command) || sample.isConnected ||
        !document.execCommand("insertText", false, "x"))
      return [command, "samp", host.innerHTML].join(" ");
    const typedText = document.createTreeWalker(host, NodeFilter.SHOW_TEXT).nextNode();
    const typedStyle = getComputedStyle(typedText.parentElement);
    if (typedStyle.fontFamily !== "monospace" || typedStyle.fontSize !== "19px")
      return [command, "sized text", host.innerHTML].join(" ");
    host.innerHTML = "<p><quasit>foo</quasit></p>";
    const partial = host.querySelector("quasit");
    selection.setBaseAndExtent(partial.firstChild, 0, partial.firstChild, 2);
    if (!document.execCommand(command) || !partial.isConnected || partial.textContent !== "o")
      return [command, "partial text", host.innerHTML].join(" ");
    host.innerHTML = "<p><quasit>foo<i>bar</i></quasit></p>";
    const wrapper = host.querySelector("quasit");
    selection.setBaseAndExtent(wrapper.firstChild, 0, wrapper.firstChild, 3);
    if (!document.execCommand(command) || !wrapper.isConnected ||
        wrapper.innerHTML !== "<i>bar</i>" || !document.execCommand("insertText", false, "x") ||
        wrapper.innerHTML !== "x<i>bar</i>")
      return [command, "partial", host.innerHTML].join(" ");
  }
  return "ok";
})()
"#).expect("deleting text inside ordinary inline containers");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_delete_keeps_the_start_block_when_a_formatting_element_owns_the_line() {
    let mut vm = new_parsed_test_vm(
        "https://delete-editing-block.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const command of ["delete", "forwardDelete"]) {
    for (const display of ["flex", "grid", "block"]) {
      for (const bold of [false, true]) {
        box.innerHTML = '<div style="display:' + display + '"><span>one</span><span>two</span></div>';
        const group = box.firstChild;
        const first = group.firstChild;
        const item = bold ? group.lastChild : first;
        if (display === "block") item.style.display = "block";
        if (bold) item.innerHTML = "<b>two</b>";
        const start = bold ? item.firstChild : item;
        if (command === "delete") selection.setBaseAndExtent(start, 0, group, 2);
        else selection.setBaseAndExtent(group, 2, start, 0);
        const ok = document.execCommand(command);
        const after = box.innerHTML;
        if (!ok || group.lastChild !== item || item.innerHTML !== "<br>" ||
            group.firstChild !== first || (bold && first.textContent !== "one") ||
            !selection.isCollapsed || selection.anchorNode !== item || selection.anchorOffset !== 0 ||
            !document.execCommand("insertText", false, "g") || !document.execCommand("insertText", false, "h") ||
            item.innerHTML !== (bold ? "<b>gh</b>" : "gh"))
          failures.push([command, display, bold, after, box.innerHTML]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#).expect("deleting content from an editing block");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_keeps_the_caret_beside_noneditable_content() {
    let mut vm = new_parsed_test_vm(
        "https://delete-inline-boundary.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const command of ["delete", "forwardDelete"]) {
    for (const after of [true, false]) {
      box.innerHTML = "<i>before</i><b><span contenteditable=false>keep</span></b><i>after</i>";
      const bold = box.querySelector("b"), fixed = bold.firstChild;
      const text = document.createTextNode("x");
      bold.insertBefore(text, after ? null : fixed);
      selection.collapse(text, command === "delete" ? 1 : 0);
      const removed = document.execCommand(command);
      if (!removed || !selection.isCollapsed || selection.anchorNode !== bold ||
          selection.anchorOffset !== Number(after) || !document.queryCommandState("bold") ||
          !document.execCommand("insertText", false, "yz") || bold.textContent !== (after ? "keepyz" : "yzkeep") ||
          fixed.parentNode !== bold || fixed.textContent !== "keep" ||
          box.firstChild.textContent !== "before" || box.lastChild.textContent !== "after")
        failures.push([command, after, box.innerHTML]);
    }
  }
  return JSON.stringify(failures);
})()
"#).expect("typing beside noneditable content");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_removes_an_emptied_formatting_run_between_text_nodes() {
    let mut vm = new_parsed_test_vm(
        "https://delete-formatting-run.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  for (const command of ["delete", "forwardDelete"]) {
    for (const css of ["false", "true"]) {
      document.execCommand("styleWithCSS", false, css);
      for (const nested of [false, true]) {
        host.innerHTML = nested ? "a<b><i>abc</i></b>b" : "a<b>abc</b>b";
        host.focus();
        const bold = host.querySelector("b");
        const text = (bold.firstElementChild || bold).firstChild;
        const left = host.firstChild;
        const right = host.lastChild;
        selection.setBaseAndExtent(text, 3, text, 0);
        if (!document.execCommand(command) || bold.isConnected || host.innerHTML !== "ab"
            || !selection.isCollapsed || selection.anchorNode !== left || selection.anchorOffset !== 1
            || host.lastChild !== right || !document.queryCommandState("bold")
            || document.queryCommandState("italic") !== nested)
          return command + " " + css + " deletion: " + host.innerHTML;
        if (!document.execCommand("insertText", false, "x") || host.textContent !== "axb"
            || !document.queryCommandState("bold") || document.queryCommandState("italic") !== nested
            || host.innerHTML !== (nested ? "a<b><i>x</i></b>b" : "a<b>x</b>b"))
          return command + " " + css + " typing: " + host.innerHTML;
      }
      for (const [tag, state] of [["b", "bold"], ["i", "italic"], ["u", "underline"],
                                  ["strong", "bold"], ["em", "italic"], ["strike", "strikeThrough"],
                                  ["s", "strikeThrough"], ["sub", "subscript"], ["sup", "superscript"]]) {
        host.innerHTML = "a<" + tag + ">abc</" + tag + ">b";
        const text = host.firstElementChild.firstChild;
        selection.setBaseAndExtent(text, 0, text, 3);
        if (!document.execCommand(command) || host.innerHTML !== "ab"
            || !document.queryCommandState(state) || !document.execCommand("insertText", false, "x")
            || host.innerHTML !== "a<" + tag + ">x</" + tag + ">b"
            || !selection.isCollapsed || selection.anchorOffset !== 1
            || selection.anchorNode !== host.firstElementChild.firstChild || !document.queryCommandState(state))
          return command + " " + css + " " + tag + " restoration: " + host.innerHTML;
      }
      host.innerHTML = "a<b>abc</b>b";
      const text = host.firstElementChild.firstChild;
      selection.setBaseAndExtent(text, 0, text, 3);
      if (!document.execCommand(command) || !document.execCommand("bold")
          || !document.execCommand("insertText", false, "x") || host.innerHTML !== "axb")
        return command + " " + css + " toggle: " + host.innerHTML;
    }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_delete_restores_inline_tags_when_the_selection_ends_outside_the_run() {
    let mut vm = new_parsed_test_vm(
        "https://delete-across-formatting.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  for (const command of ["delete", "forwardDelete"]) {
    for (const css of ["false", "true"]) {
      document.execCommand("styleWithCSS", false, css);
      for (const [tag, state] of [["strong", "bold"], ["em", "italic"], ["s", "strikeThrough"],
                                  ["u", "underline"], ["sup", "superscript"], ["sub", "subscript"]]) {
        host.innerHTML = "foo<" + tag + ">bar</" + tag + ">baz";
        const text = host.firstElementChild.firstChild;
        selection.setBaseAndExtent(text, 0, host.lastChild, 3);
        if (!document.execCommand(command) || host.innerHTML !== "foo" || !document.queryCommandState(state) ||
            !document.execCommand("insertText", false, "x") || host.innerHTML !== "foo<" + tag + ">x</" + tag + ">" ||
            !selection.isCollapsed || selection.anchorNode !== host.firstElementChild.firstChild ||
            selection.anchorOffset !== 1 || !document.queryCommandState(state))
          return [command, css, tag, host.innerHTML].join(" ");
      }
      const before = "a<strong><em>bcd</em></strong>ef";
      host.innerHTML = before;
      selection.setBaseAndExtent(host.lastChild, 1, host.querySelector("em").firstChild, 0);
      if (!document.execCommand(command) || host.innerHTML !== "af" ||
          !document.execCommand("insertText", false, "x") || host.innerHTML !== "a<strong><em>x</em></strong>f" ||
          !document.execCommand("undo") || !document.execCommand("undo") || host.innerHTML !== before ||
          selection.toString() !== "bcde" || selection.anchorOffset !== 1 || selection.focusOffset !== 0)
        return [command, css, "backward", host.innerHTML].join(" ");
    }
  }
  return "ok";
})()
"#,
        )
        .expect("delete across inline formatting and type");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insert_paragraph_keeps_the_empty_editors_first_line() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-placeholder.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  document.execCommand("styleWithCSS", false, "false");
  for (const sep of ["div", "p"]) {
    document.execCommand("defaultParagraphSeparator", false, sep);
    for (const mode of ["direct", "delete", "placeholder"]) {
      host.innerHTML = mode === "placeholder" ? "<br>" : "<div><b>abc</b></div>";
      host.focus();
      const original = host.firstChild;
      if (mode === "placeholder") {
        selection.collapse(host, 0);
      } else {
        const text = host.querySelector("b").firstChild;
        selection.setBaseAndExtent(text, 0, text, 3);
      }
      if (mode === "delete" && (!document.execCommand("delete") || host.innerHTML !== "<br>"))
        return "placeholder: " + host.innerHTML;
      const line = host.firstChild;
      if (!document.execCommand("insertParagraph")
          || host.innerHTML !== "<br><" + sep + "><br></" + sep + ">"
          || original.isConnected !== (mode === "placeholder")
          || (mode !== "direct" && host.firstChild !== line)
          || selection.anchorNode !== host.lastChild || selection.anchorOffset !== 0)
        return mode + " split: " + host.innerHTML;
      const expected = mode === "placeholder" ? "x" : "<b>x</b>";
      if (!document.execCommand("insertText", false, "x") || host.lastChild.innerHTML !== expected)
        return mode + " typing: " + host.innerHTML;
    }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insert_paragraph_keeps_inline_runs_in_their_blockquote() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-blockquote.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  for (const tag of ["div", "p"]) {
    document.execCommand("defaultParagraphSeparator", false, tag);
    const wrap = text => "<" + tag + ">" + text + "</" + tag + ">";
    host.innerHTML = '<blockquote cite="source"><p>before</p><b>abcd</b><p>after</p></blockquote>';
    const quote = host.firstChild;
    const [before, bold, after] = quote.children;
    selection.collapse(bold.firstChild, 2);
    if (!document.execCommand("insertParagraph") || host.childNodes.length !== 1 ||
        host.firstChild !== quote || quote.getAttribute("cite") !== "source" ||
        quote.firstChild !== before || quote.lastChild !== after ||
        quote.innerHTML !== "<p>before</p>" + wrap("<b>ab</b>") + wrap("<b>cd</b>") + "<p>after</p>" ||
        !quote.children[2].contains(selection.anchorNode) || !selection.isCollapsed) {
      return host.innerHTML;
    }

    quote.innerHTML = "<p>abcd</p>";
    const paragraph = quote.firstChild;
    selection.collapse(paragraph.firstChild, 2);
    if (!document.execCommand("insertParagraph") || quote.firstChild !== paragraph ||
        quote.innerHTML !== "<p>ab</p><p>cd</p>") {
      return host.innerHTML;
    }
  }

  host.innerHTML = "<ul><li><blockquote>abcd</blockquote></li></ul>";
  selection.collapse(host.querySelector("blockquote").firstChild, 2);
  if (!document.execCommand("insertParagraph") ||
      host.innerHTML !== "<ul><li><blockquote>ab</blockquote></li><li><blockquote>cd</blockquote></li></ul>") {
    return host.innerHTML;
  }
  return "ok";
})()
"#,
        )
        .expect("paragraph insertion should preserve the surrounding quote and adjacent blocks");
    assert_eq!(result, "ok");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_enter_at_table_boundaries_breaks_in_the_next_editable_cell() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-in-table.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        const sel = getSelection();
        host.focus();
        const html = '<table><colgroup><col></colgroup><tbody><tr><th>A</th>' +
          '<td contenteditable="false">B</td><td>C</td></tr><tr><td>D</td></tr></tbody></table>';
        let grid, input;
        host.oninput = event => input = event.inputType;
        function prepare(tag, offset) {
          host.innerHTML = html;
          grid = Array.from(host.querySelectorAll("*"));
          input = "";
          sel.collapse(host.querySelector(tag), offset);
        }
        function verify(letter) {
          const cell = grid.find(node => node.textContent === letter && node.matches("th, td"));
          return host.innerHTML === html.replace(">" + letter, "><br>" + letter)
            && grid.every(node => host.contains(node)) && input === "insertParagraph"
            && sel.isCollapsed && cell.contains(sel.anchorNode);
        }
    "#,
    )
    .unwrap();
    for (tag, offset, expected) in [
        ("table", 0, "A"),
        ("colgroup", 0, "A"),
        ("col", 0, "A"),
        ("tbody", 0, "A"),
        ("tr", 0, "A"),
        ("tr", 1, "C"),
        ("tr", 2, "C"),
        ("tbody", 1, "D"),
    ] {
        vm.eval(&format!("prepare('{tag}', {offset})")).unwrap();
        vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
            .unwrap();
        assert_eq!(
            vm.eval(&format!("verify('{expected}') || host.innerHTML"))
                .unwrap(),
            "true",
            "{tag} at {offset}"
        );
    }
}

#[test]
fn text_commands_treat_select_as_a_single_editable_object() {
    let mut vm = new_parsed_test_vm(
        "https://select-edit.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
      (() => {
        const host = document.querySelector("div");
        const sel = getSelection();
        host.focus();
        let inputs = 0;
        host.oninput = () => ++inputs;
        for (const command of ["delete", "forwardDelete", "insertText"]) {
          host.innerHTML = "<p>before</p><select multiple><optgroup><option>one</option>" +
                           "<option selected>two</option></optgroup></select><p>after</p>";
          const control = host.children[1];
          const [a, b] = control.options;
          const before = host.innerHTML;
          inputs = 0;
          for (const args of [
            [a.firstChild, 1, a.firstChild, 1],
            [host.firstChild.firstChild, 3, a.firstChild, 2],
            [host.lastChild.firstChild, 2, b, 0],
            [a, 0, b, 1],
            [control.firstChild, 0, control.firstChild, 2],
            [control, 0, control, 1],
          ]) {
            sel.setBaseAndExtent(...args);
            const range = sel.getRangeAt(0);
            if (document.queryCommandEnabled(command) || document.execCommand(command, false, "X") ||
                inputs || host.innerHTML !== before || control.options[1] !== b || !b.selected ||
                sel.getRangeAt(0) !== range) return command + " edited the options";
          }
          sel.setBaseAndExtent(host, 1, host, 2);
          if (!document.queryCommandEnabled(command) || !document.execCommand(command, false, "X") ||
              inputs !== 1 || host.contains(control) || control.options[1] !== b ||
              host.textContent !== (command === "insertText" ? "beforeXafter" : "beforeafter"))
            return command + " did not replace the control";
        }
        return "ok";
      })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_text_edits_recheck_select_boundaries_after_beforeinput() {
    let mut vm = new_parsed_test_vm(
        "https://select-key.test/",
        "<!doctype html><div contenteditable>abc<select><option>def</option></select></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        const option = host.querySelector("option").firstChild;
        const sel = getSelection();
        host.focus();
        let events = [];
        host.onbeforeinput = () => {
          events.push("beforeinput");
          sel.collapse(option, 1);
        };
        host.oninput = () => events.push("input");
    "#,
    )
    .unwrap();
    for (key, code, text) in [
        ("Delete", "Delete", ""),
        ("Backspace", "Backspace", ""),
        ("x", "KeyX", "x"),
    ] {
        vm.eval("events = []; sel.collapse(host.firstChild, 1)")
            .unwrap();
        vm.dispatch_key_event("keydown", key, code, text, 0, false, !text.is_empty())
            .unwrap();
        assert_eq!(
            vm.eval("events.join() + ':' + host.textContent").unwrap(),
            "beforeinput:abcdef",
            "{key}"
        );
        vm.eval("events = []; sel.collapse(option, 1)").unwrap();
        vm.dispatch_key_event("keydown", key, code, text, 0, false, !text.is_empty())
            .unwrap();
        assert_eq!(
            vm.eval("events.join() + ':' + host.textContent").unwrap(),
            ":abcdef",
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_enter_moves_outside_the_selected_control() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-in-select.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        const sel = getSelection();
        host.focus();
        const html = "<select><optgroup><option>A</option><option>B</option></optgroup></select>";
        let control, selected;
        function prepare(tag, after) {
          host.innerHTML = "<div>left" + html + "right</div>";
          control = host.querySelector("select");
          selected = control.options[1];
          control.selectedIndex = 1;
          const node = after ? selected.firstChild : host.querySelector(tag);
          sel.collapse(node, after ? node.length : 0);
        }
        function verify(after) {
          const left = "<div>left" + (after ? html : "") + "</div>";
          const right = "<div>" + (after ? "" : html) + "right</div>";
          return host.innerHTML === left + right && host.querySelector("select") === control
            && control.options[1] === selected && control.selectedIndex === 1
            && sel.isCollapsed && host.lastChild.contains(sel.anchorNode)
            && !control.contains(sel.anchorNode);
        }
    "#,
    )
    .unwrap();
    for (tag, after) in [
        ("select", false),
        ("optgroup", false),
        ("option", false),
        ("option", true),
    ] {
        vm.eval(&format!("prepare('{tag}', {after})")).unwrap();
        vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
            .unwrap();
        assert_eq!(
            vm.eval(&format!("verify({after}) || host.innerHTML"))
                .unwrap(),
            "true",
            "{tag} after={after}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_enter_keeps_a_button_legend_or_caption_intact() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-in-unsplittable-container.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        host.focus();
        const sel = getSelection();
        let container, input;
        host.oninput = event => input = event.inputType;
        function prepare(html, tag, offset) {
          host.innerHTML = "<div>" + html + "</div>";
          container = host.querySelector(tag);
          input = "";
          const text = document.createTreeWalker(container, NodeFilter.SHOW_TEXT).nextNode();
          sel.collapse(offset ? text : container, offset);
        }
    "#,
    )
    .unwrap();
    for (tag, html, offset, expected) in [
        (
            "button",
            "<button>abc</button>",
            0,
            "<button><br>abc</button>",
        ),
        (
            "legend",
            "<fieldset><legend>abc</legend></fieldset>",
            0,
            "<fieldset><legend><br>abc</legend></fieldset>",
        ),
        (
            "caption",
            "<table><caption>abc</caption></table>",
            0,
            "<table><caption><br>abc</caption></table>",
        ),
        (
            "legend",
            "<fieldset><legend><b>abc</b></legend></fieldset>",
            1,
            "<fieldset><legend><b>a<br>bc</b></legend></fieldset>",
        ),
        (
            "caption",
            "<table><caption><p>abc</p></caption></table>",
            1,
            "<table><caption><p>a</p><p>bc</p></caption></table>",
        ),
    ] {
        vm.eval(&format!("prepare('{html}', '{tag}', {offset})"))
            .unwrap();
        vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
            .unwrap();
        assert_eq!(
            vm.eval("host.innerHTML").unwrap(),
            format!("<div>{expected}</div>"),
            "{html}"
        );
        assert_eq!(
            vm.eval("sel.isCollapsed && container.contains(sel.focusNode) && input")
                .unwrap(),
            "insertParagraph",
            "{html}"
        );
    }
}

#[test]
fn exec_command_insert_paragraph_in_phrasing_hosts_respects_local_white_space() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-in-phrasing-host.test/",
        "<!doctype html><span contenteditable></span><p contenteditable></p>",
    );
    let result = vm.eval(r#"
(() => {
  for (const host of document.querySelectorAll("[contenteditable]")) {
    host.style.cssText = "display:block; white-space:pre-wrap";
    host.focus();
    for (const [command, value] of [["insertParagraph", ""], ["insertText", "\n"]]) {
      for (const [markup, expected] of [
        ["ab", "a\nb"],
        ['<b style="white-space:normal">ab</b>', '<b style="white-space:normal">a<br>b</b>'],
        ['<b style="display:block">ab</b>', '<b style="display:block">a</b><b style="display:block">b</b>'],
      ]) {
        host.innerHTML = markup;
        const text = host.firstChild.firstChild || host.firstChild;
        getSelection().collapse(text, 1);
        if (!document.execCommand(command, false, value) || host.innerHTML !== expected)
          return [host.localName, command, markup, host.innerHTML].join(" ");
        if (!document.execCommand("insertText", false, "x") || host.textContent.replace("\n", "") !== "axb")
          return "wrong caret in " + host.outerHTML;
      }
    }
  }
  return "ok";
})()
"#).expect("an inline-only host should keep its own paragraph structure");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insert_paragraph_wraps_inline_styled_paragraphs_in_divs() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-inline-block.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  host.focus();
  document.execCommand("defaultParagraphSeparator", false, "p");
  for (const [tag, display] of [["p", "inline"], ["div", "inline-block"]]) {
    const wrap = text => '<' + tag + ' style="display:' + display + '">' + text + '</' + tag + '>';
    for (const offset of [0, 1, 2]) {
      host.innerHTML = "<p>before</p>" + wrap("ab") + "<p>after</p>";
      const before = host.firstChild, after = host.lastChild;
      getSelection().collapse(host.children[1].firstChild, offset);
      const left = wrap("ab".slice(0, offset) || "<br>");
      const right = wrap("ab".slice(offset) || "<br>");
      if (!document.execCommand("insertParagraph") || before !== host.firstChild || after !== host.lastChild ||
          host.innerHTML !== "<p>before</p><div>" + left + "</div><div>" + right + "</div><p>after</p>")
        return [tag, offset, host.innerHTML].join(" ");
      if (!host.children[2].firstChild.contains(getSelection().anchorNode))
        return "caret outside continuation at " + offset;
    }
  }
  return "ok";
})()
"#).expect("a split inline paragraph should get a block wrapper");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insert_paragraph_leaves_collapsed_edge_spaces_outside_the_run() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-paragraph-spaces.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  const a = '<span contenteditable="false">A</span>';
  const b = '<span contenteditable="false">B</span>';
  for (const [mode, space, outside] of [
    ["normal", " ", true], ["normal", "\t \n", true],
    ["pre-wrap", " ", false], ["pre-line", "\n", false], ["normal", "&nbsp;", false],
  ]) {
    host.style.whiteSpace = mode;
    host.innerHTML = space + a + " ; " + b + space;
    const first = host.firstChild, last = host.lastChild;
    selection.collapse(host, 2);
    const separator = mode === "pre-wrap" ? " ; " : "&nbsp;; ";
    const expected = outside
      ? space + "<div>" + a + "</div><div>" + separator + b + "</div>" + space
      : "<div>" + space + a + "</div><div>" + separator + b + space + "</div>";
    if (!document.execCommand("insertParagraph") || host.innerHTML !== expected ||
        (outside && (host.firstChild !== first || host.lastChild !== last)) ||
        selection.anchorNode !== host.lastElementChild.firstChild || selection.anchorOffset !== 0) {
      return [mode, space, host.innerHTML, selection.anchorOffset].join("|");
    }
  }
  return "ok";
})()
"#,
        )
        .expect("paragraph wrapping should respect white-space at the edges of the inline run");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insert_paragraph_promotes_empty_nested_list_items() {
    let mut vm = new_parsed_test_vm(
        "https://nested-list-paragraph.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const box = document.querySelector("div");
  box.focus();
  const sel = getSelection();
  const failures = [];
  function promote(html, expected) {
    box.innerHTML = html;
    const original = box.innerHTML;
    const item = box.querySelector("#empty");
    const tail = box.querySelector("#tail");
    sel.collapse(item, 0);
    if (!document.execCommand("insertParagraph") || box.innerHTML !== expected ||
        sel.anchorNode !== item || sel.anchorOffset !== 0 || !sel.isCollapsed ||
        box.querySelector("#tail") !== tail) {
      failures.push([original, box.innerHTML]);
      return;
    }
    if (!document.execCommand("undo") || box.innerHTML !== original ||
        !document.execCommand("redo") || box.innerHTML !== expected)
      failures.push(["history", original, box.innerHTML]);
  }
  for (const separator of ["div", "p"]) {
    document.execCommand("defaultParagraphSeparator", false, separator);
    const li = '<li id="empty"><br></li>';
    const dt = '<dt id="empty"><br></dt>';
    const dd = '<dd id="empty"><br></dd>';
    const tail = '<dd id="tail">baz</dd>';
    promote('<ol><li>foo</li><ul>' + li + '</ul></ol>',
            '<ol><li>foo</li>' + li + '</ol>');
    promote('<ul><li>foo<ol>' + li + '<li id="tail">bar</li></ol></li></ul>',
            '<ul><li>foo</li><li id="empty"><br><ol><li id="tail">bar</li></ol></li></ul>');
    promote('<dl><dt>foo<dd>bar<dl>' + dt + tail + '</dl></dl>',
            '<dl><dt>foo</dt><dd>bar</dd>' + dt + '<dd><dl>' + tail + '</dl></dd></dl>');
    promote('<dl><dt>foo<dd>bar<dl><dt>baz' + dd + '</dl></dl>',
            '<dl><dt>foo</dt><dd>bar<dl><dt>baz</dt></dl></dd>' + dd + '</dl>');
    promote('<dl><dd>foo<dl><dt>bar' + dt + tail + '</dl></dd></dl>',
            '<dl><dd>foo<dl><dt>bar</dt></dl></dd>' + dt + '<dd><dl>' + tail + '</dl></dd></dl>');

    box.innerHTML = '<dl><dt>foo</dt>' + dd + '</dl>';
    sel.collapse(box.querySelector("#empty"), 0);
    if (!document.execCommand("insertParagraph") ||
        box.innerHTML !== '<dl><dt>foo</dt></dl><' + separator + '><br></' + separator + '>')
      failures.push(["top-level list", box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"##,
        )
        .expect("promoting an empty nested list item");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_insert_paragraph_replaces_whole_blocks_before_a_paragraph() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-replacement.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  host.focus();
  for (const tag of ["div", "p"]) {
    document.execCommand("defaultParagraphSeparator", false, tag);
    for (const [prefix, selected, backwards] of [
      ["<p>foo</p>", "<h1>bar</h1>", false],
      ["<p>foo</p>", "<p>one</p><div>two</div>", true],
      ["", "<p>one</p>", true],
    ]) {
      host.innerHTML = prefix + selected + "<p>baz</p>";
      const start = prefix ? 1 : 0;
      const end = host.childNodes.length - 1;
      const before = host.firstChild, after = host.lastChild;
      selection.setBaseAndExtent(host, backwards ? end : start, host, backwards ? start : end);
      const original = host.innerHTML;
      const expected = prefix + "<" + tag + "><br></" + tag + "><p>baz</p>";
      const ok = document.execCommand("insertParagraph");
      const line = host.childNodes[start];
      if (!ok || host.innerHTML !== expected ||
          (prefix && host.firstChild !== before) || host.lastChild !== after ||
          !selection.isCollapsed || selection.anchorNode !== line || selection.anchorOffset !== 0 ||
          !document.execCommand("undo") || host.innerHTML !== original ||
          selection.anchorOffset !== (backwards ? end : start) ||
          selection.focusOffset !== (backwards ? start : end) ||
          !document.execCommand("redo") || host.innerHTML !== expected ||
          !document.execCommand("insertText", false, "x") ||
          host.childNodes[start].innerHTML !== "x" || host.lastChild.textContent !== "baz") {
        failures.push([tag, selected, host.innerHTML, selection.anchorOffset]);
      }
    }
    const empty = "<" + tag + "><br></" + tag + ">";
    for (const [selected, suffix] of [["<h1>bar</h1>", ""], ["bar", "<p>baz</p>"]]) {
      host.innerHTML = "<p>foo</p>" + selected + suffix;
      selection.setBaseAndExtent(host, 1, host, 2);
      if (!document.execCommand("insertParagraph") ||
          host.innerHTML !== "<p>foo</p>" + empty + empty + suffix) {
        failures.push([tag, selected, suffix, host.innerHTML]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_insert_paragraph_preserves_explicit_and_adjacent_empty_blocks() {
    let mut vm = new_parsed_test_vm(
        "https://explicit-paragraphs.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  document.execCommand("defaultParagraphSeparator", false, "p");
  function split(html) {
    host.innerHTML = html;
    host.focus();
    const first = host.firstChild;
    const text = first.firstChild;
    getSelection().setBaseAndExtent(text, 0, text, 3);
    return document.execCommand("insertParagraph") && first.isConnected && host.innerHTML;
  }
  for (const html of ["<table><tr><td>abc</td></tr></table>", "abc<img>"]) {
    host.innerHTML = html;
    host.focus();
    getSelection().selectAllChildren(host);
    if (!document.execCommand("insertParagraph") || host.innerHTML !== "<p><br></p><p><br></p>")
      return html + ": " + host.innerHTML;
  }
  for (const command of ["delete", "forwardDelete", "insertParagraph"]) {
    for (const tail of ["<br>", "<br><br>"]) {
      host.innerHTML = "<div>abc" + tail + "</div>";
      const first = host.firstChild;
      getSelection().selectAllChildren(first);
      const line = "<div><br></div>";
      if (!document.execCommand(command) || host.firstChild !== first ||
          host.innerHTML !== (command === "insertParagraph" ? line + line : line))
        return command + " " + tail + ": " + host.innerHTML;
    }
  }
  return [split('<div class="keep">abc</div>'), split("<div>abc</div><p>x</p>"),
          split("<div>abc<br></div>")].join("|");
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            r#"<div class="keep"><br></div><div class="keep"><br></div>"#,
            "|<div><br></div><div><br></div><p>x</p>",
            "|<div><br></div><div><br></div>"
        )
    );
}

#[test]
fn exec_command_delete_includes_hidden_nodes_between_caret_and_content() {
    let mut vm = new_storage_html_test_vm("https://exec-command-delete-hidden-nodes.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.createElement("div");
  editor.contentEditable = "true";
  document.body.append(editor);
  editor.focus();
  const selection = getSelection();
  const hidden = '<span hidden>first</span><span style="display:none">second</span>';
  const results = [];
  for (const forward of [false, true]) {
    const command = forward ? "forwardDelete" : "delete";
    for (const inText of [false, true]) {
      editor.innerHTML = `abc${hidden}def`;
      if (inText) {
        selection.collapse(forward ? editor.firstChild : editor.lastChild, forward ? 3 : 0);
      } else {
        selection.collapse(editor, forward ? 1 : 3);
      }
      document.execCommand(command);
      results.push(editor.innerHTML, selection.isCollapsed);
      document.execCommand("insertText", false, "x");
      results.push(editor.innerHTML);
    }
    editor.innerHTML = forward ? `abc${hidden}` : `${hidden}def`;
    const original = editor.innerHTML;
    selection.collapse(forward ? editor.firstChild : editor.lastChild, forward ? 3 : 0);
    document.execCommand(command);
    results.push(editor.innerHTML === original);
  }
  return JSON.stringify(results);
})()
"#,
        )
        .expect("deleting past hidden nodes should keep the caret at the visible edit");
    assert_eq!(
        result,
        r#"["abdef",true,"abxdef","abdef",true,"abxdef",true,"abcef",true,"abcxef","abcef",true,"abcxef",true]"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn mouse_drag_extends_an_editable_selection_before_release() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-selection.test/",
        r#"<!doctype html>
        <div contenteditable style="position:absolute;left:20px;top:20px;width:500px;line-height:30px">abc<i>de</i><b>fgh</b></div>"#,
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        const selection = getSelection();
        const endpoints = () => [
          selection.anchorNode.data, selection.anchorOffset,
          selection.focusNode.data, selection.focusOffset
        ].join('/');
        const releases = [];
        for (const type of ['pointerup', 'mouseup']) {
          editor.addEventListener(type, () => releases.push(endpoints()));
        }
        "#,
    )
    .unwrap();
    let mouse = |vm: &mut StandaloneScriptVmHarness, x, event, button, buttons| {
        vm.dispatch_mouse_event_at_point(x, 35., event, button, Some(buttons), 0., 0.)
            .unwrap();
    };
    mouse(&mut vm, 400., "mousedown", 0, 1);
    mouse(&mut vm, 21., "mousemove", -1, 1);
    assert_eq!(vm.eval("endpoints()").unwrap(), "fgh/3/abc/0");
    mouse(&mut vm, 21., "mouseup", 0, 0);
    assert_eq!(
        vm.eval("releases.join('|')").unwrap(),
        "fgh/3/abc/0|fgh/3/abc/0"
    );
    vm.eval(
        "selection.collapse(editor.firstChild, 0); editor.onmousedown = e => e.preventDefault()",
    )
    .unwrap();
    mouse(&mut vm, 21., "mousedown", 0, 1);
    mouse(&mut vm, 400., "mousemove", -1, 1);
    mouse(&mut vm, 400., "mouseup", 0, 0);
    assert_eq!(vm.eval("endpoints()").unwrap(), "abc/0/abc/0");
}

#[cfg(feature = "devtools")]
#[test]
fn mouse_caret_tracks_the_hit_text_in_the_focused_editor() {
    let mut vm = new_rendered_test_vm(
        "https://mouse-caret.test/",
        r#"<!doctype html>
        <div contenteditable style="position:absolute;left:20px;top:20px;width:500px;line-height:30px">abc<i>de</i><b>fgh</b></div>
        <div id="other" contenteditable>other</div>"#,
    );
    vm.eval(
        r#"
        const editor = document.querySelector('div');
        const caret = () => {
          const s = getSelection();
          return [s.anchorNode.data, s.anchorOffset, s.focusNode.data, s.focusOffset, s.isCollapsed].join('/');
        };
        "#,
    )
    .unwrap();
    let mut click = |x: f64, modifiers, setup: &str| {
        vm.eval(setup).unwrap();
        for (event, buttons) in [("mousedown", 1), ("mouseup", 0)] {
            vm.dispatch_mouse_event_at_point_with_pointer_and_modifiers(
                x,
                35.,
                event,
                0,
                Some(buttons),
                1,
                0.,
                0.,
                Default::default(),
                modifiers,
                false,
            )
            .unwrap();
        }
        vm.eval("caret()").unwrap()
    };
    assert_eq!(click(400., 0, "editor.focus()"), "fgh/3/fgh/3/true");
    assert_eq!(
        click(
            21.,
            0,
            "editor.addEventListener('mousedown', e => e.preventDefault(), {once:true})"
        ),
        "fgh/3/fgh/3/true"
    );
    assert_eq!(click(21., 8, "void 0"), "fgh/3/abc/0/false");
    assert_eq!(
        click(
            21.,
            0,
            "getSelection().collapse(editor.lastChild.firstChild, 3)"
        ),
        "abc/0/abc/0/true"
    );
    assert_eq!(
        click(
            400.,
            0,
            "editor.blur(); editor.onfocus = () => document.getElementById('other').focus()"
        ),
        "other/0/other/0/true"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_backspace_joins_list_items_at_the_reported_boundary() {
    let mut vm = new_parsed_test_vm(
        "https://list-backspace.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        const log = [];
        function prepare(html) {
          log.length = 0;
          editor.innerHTML = html;
          getSelection().collapse(editor.querySelectorAll("li, dt, dd")[1].firstChild, 0);
        }
        editor.onbeforeinput = e => {
          const [r] = e.getTargetRanges();
          log.push([e.inputType, r.startContainer.data, r.startOffset,
                    r.endContainer.data, r.endOffset].join('/'));
        };
        editor.oninput = e => log.push(e.inputType);
        "#,
    )
    .unwrap();
    let mut backspace = |setup: &str| {
        vm.eval(setup).unwrap();
        vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
            .unwrap();
        vm.eval("[...log, editor.innerHTML].join('|')").unwrap()
    };
    assert_eq!(
        backspace("prepare('<ol><li>a😀</li><li>bc</li></ol>')"),
        "deleteContentBackward/a😀/3/bc/0|deleteContentBackward|<ol><li>a😀bc</li></ol>"
    );
    assert_eq!(
        backspace("prepare('<dl><dt>a</dt></dl><dl><dd>bc</dd></dl>')"),
        "deleteContentBackward/a/1/bc/0|deleteContentBackward|<dl><dt>abc</dt></dl>"
    );
    assert_eq!(
        backspace("prepare('<ul><li>a</li></ul><dl><dt>bc</dt><dd>d</dd></dl>')"),
        "deleteContentBackward/a/1/bc/0|deleteContentBackward|<ul><li>abc</li></ul><dl><dd>d</dd></dl>"
    );
    assert_eq!(
        backspace(
            "prepare('<ul><li>a</li><li>bc</li></ul>'); editor.addEventListener('beforeinput', e => e.preventDefault(), { once: true })"
        ),
        "deleteContentBackward/a/1/bc/0|<ul><li>a</li><li>bc</li></ul>"
    );
    assert_eq!(
        backspace(
            "editor.addEventListener('beforeinput', () => getSelection().collapse(editor.lastChild.lastChild.firstChild, 2), { once: true }); log.length = 0"
        ),
        "deleteContentBackward/a/1/bc/0|deleteContentBackward|<ul><li>a</li><li>b</li></ul>"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_backspace_joins_an_indented_paragraph_at_the_previous_line() {
    let mut vm = new_parsed_test_vm(
        "https://backspace-indented-block.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(r#"
        const host = document.querySelector("div");
        const selection = getSelection();
        host.focus();
        const cases = [
          ["<pre>a</pre>\n<blockquote><b>b<br>c</b></blockquote>", "<pre>a<b>b</b></pre><blockquote><b>c</b></blockquote>"],
          ["<p>a</p><blockquote><p>b</p><p>c</p></blockquote>", "<p>ab</p><blockquote><p>c</p></blockquote>"],
          ["<blockquote><p>a</p><p>b</p></blockquote>", "<blockquote><p>ab</p></blockquote>"],
          ['<p>a</p><div style="margin-left:40px">b</div>', '<p>ab</p>'],
          ["<p>a</p><p contenteditable=\"false\">x</p><blockquote>b</blockquote>", "<p>ab</p>"],
          ["<blockquote><p>b</p></blockquote>"],
          ['<div style="margin-left:40px">b</div>'],
          ['<p contenteditable="false">x</p><blockquote>b</blockquote>'],
        ];
        let before, input, start, initial;
        function prepare(i) {
          host.innerHTML = initial = cases[i][0];
          const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
          while (walker.nextNode() && walker.currentNode.data !== "b") {}
          start = walker.currentNode;
          selection.collapse(start, 0);
          before = input = "";
        }
        host.onbeforeinput = e => {
          const [range] = e.getTargetRanges();
          if (range && range.startContainer !== range.endContainer) before = e.inputType;
        };
        host.oninput = e => input = e.inputType;
        function check(i) {
          const expected = cases[i][1];
          if (!selection.isCollapsed || host.innerHTML !== (expected || initial)) return host.innerHTML;
          if (!expected)
            return !input && selection.anchorNode === start && selection.anchorOffset === 0 ? "ok" : "edited";
          if (before !== "deleteContentBackward" || input !== before) return "events " + before + "/" + input;
          if (selection.anchorNode.data !== "a" || selection.anchorOffset !== 1) return "caret";
          if (!document.execCommand("undo") || host.innerHTML !== initial) return "undo " + host.innerHTML;
          if (!document.execCommand("redo") || host.innerHTML !== expected) return "redo " + host.innerHTML;
          return "ok";
        }
    "#).unwrap();
    let count: usize = vm.eval("cases.length").unwrap().parse().unwrap();
    for index in 0..count {
        vm.eval(&format!("prepare({index})")).unwrap();
        vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval(&format!("check({index})")).unwrap(),
            "ok",
            "case {index}"
        );
    }
}

#[test]
fn block_commands_on_the_html_selection_stay_inside_the_original_body() {
    let mut vm = new_parsed_test_vm(
        "https://edit-body-blocks.test/",
        "<!doctype html><title>keep</title><body>abc</body>",
    );
    vm.eval(r#"
        const root = document.documentElement, head = document.head, body = document.body;
        const selection = getSelection();
        for (const design of [false, true]) {
          if (design) {
            root.removeAttribute("contenteditable");
            document.designMode = "on";
          } else {
            root.contentEditable = "true";
          }
          for (const [command, value, expected] of [
            ["insertParagraph", "", "<br><div><br></div>"],
            ["insertHorizontalRule", "", "<hr>"],
            ["indent", "", "<blockquote>abc</blockquote>"],
            ["insertOrderedList", "", "<ol><li>abc</li></ol>"],
            ["formatBlock", "p", "<p>abc</p>"],
          ]) {
            selection.setBaseAndExtent(root, 2, root, 0);
            if (!document.execCommand(command, false, value) || document.body !== body ||
                root.childNodes.length !== 2 || document.head !== head || body.innerHTML !== expected)
              throw new Error(command + " edit " + root.innerHTML);
            if (!document.execCommand("undo") || body.innerHTML !== "abc" ||
                selection.anchorNode !== root || selection.anchorOffset !== 2 ||
                selection.focusNode !== root || selection.focusOffset !== 0)
              throw new Error(command + " undo " + root.innerHTML);
          }
        }
    "#).expect("block edits must preserve the document elements and original selection");
}

#[test]
fn editing_across_a_body_edge_respects_partial_and_uneditable_content() {
    let mut vm = new_parsed_test_vm(
        "https://edit-body-edge.test/",
        "<!doctype html><html contenteditable><title>keep</title><body>abc</body></html>",
    );
    vm.eval(r#"
        const root = document.documentElement, head = document.head, body = document.body;
        const selection = getSelection();
        selection.setBaseAndExtent(root, 0, body.firstChild, 2);
        if (!document.execCommand("delete") || body.innerHTML !== "c" ||
            document.head !== head || document.body !== body || !body.contains(selection.anchorNode))
          throw new Error("prefix: " + root.innerHTML);
        body.textContent = "abc";
        selection.setBaseAndExtent(root, 2, body.firstChild, 1);
        if (!document.execCommand("insertText", false, "x") || body.innerHTML !== "ax")
          throw new Error("suffix: " + root.innerHTML);
        for (const attr of ["contenteditable", "inert", "hidden"]) {
          body.setAttribute(attr, attr === "contenteditable" ? "false" : "");
          selection.selectAllChildren(root);
          document.execCommand("delete");
          document.execCommand("insertText", false, "x");
          if (document.body !== body || body.innerHTML !== "ax" || document.head !== head)
            throw new Error(attr + ": " + root.innerHTML);
          body.removeAttribute(attr);
        }
    "#).expect("only editable text inside the selected part of the body should change");
}

#[test]
fn editing_a_selection_on_html_keeps_the_document_structure_and_undo_range() {
    let mut vm = new_parsed_test_vm(
        "https://edit-document.test/",
        "<!doctype html><html contenteditable><title>keep</title><body>abc</body></html>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement, head = document.head, body = document.body;
  const title = head.firstChild, selection = getSelection();
  const observer = new MutationObserver(() => {});
  observer.observe(root, {childList: true});
  for (const command of ["delete", "forwardDelete", "insertText"]) {
    const typing = command === "insertText";
    if (command === "delete") selection.selectAllChildren(root);
    else selection.setBaseAndExtent(root, 2, root, typing ? 1 : 0);
    const range = selection.getRangeAt(0);
    const before = [selection.anchorOffset, selection.focusOffset];
    const edited = () => document.body === body && document.head === head &&
      title === head.firstChild && document.title === "keep" &&
      body.innerHTML === (typing ? "x" : "<br>") &&
      selection.isCollapsed && body.contains(selection.anchorNode);
    if (!document.execCommand(command, false, "x") || !edited())
      return command + " edit " + root.innerHTML;
    if (!document.execCommand("undo") || body.innerHTML !== "abc" ||
        selection.anchorNode !== root || selection.focusNode !== root ||
        selection.anchorOffset !== before[0] || selection.focusOffset !== before[1])
      return command + " undo " + root.innerHTML;
    if (!document.execCommand("redo") || !edited() || !document.execCommand("undo") ||
        observer.takeRecords().length || range.commonAncestorContainer !== root)
      return command + " redo " + root.innerHTML;
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_of_the_html_selection_targets_the_body_contents() {
    let mut vm = new_parsed_test_vm(
        "https://edit-document.test/",
        "<!doctype html><html contenteditable><title>keep</title><body>abc</body></html>",
    );
    vm.eval(r#"
        const root = document.documentElement, head = document.head, body = document.body;
        const selection = getSelection(), events = [];
        root.focus();
        root.addEventListener("beforeinput", event => {
            const [range] = event.getTargetRanges();
            events.push(event.target === root && range.startContainer === body.firstChild &&
              range.startOffset === 0 && range.endContainer === body.firstChild && range.endOffset === 3);
            if (events.length === 1) event.preventDefault();
        });
        root.addEventListener("input", event => events.push(event.inputType));
    "#).unwrap();
    vm.dispatch_key_event("keydown", "a", "KeyA", "", 2, false, false)
        .unwrap();
    vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("events.join() + '|' + body.innerHTML + '|' + selection.isCollapsed")
            .unwrap(),
        "true|abc|false"
    );
    vm.eval("selection.selectAllChildren(root)").unwrap();
    vm.dispatch_key_event("keydown", "Delete", "Delete", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"[
          events.join(), document.head === head, document.body === body, body.innerHTML,
          selection.isCollapsed, selection.anchorNode === body, selection.anchorOffset
        ].join("|")"#
        )
        .unwrap(),
        "true,true,deleteContentForward|true|true|<br>|true|true|0"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_joins_paragraphs_without_detaching_document_metadata() {
    let mut vm = new_parsed_test_vm(
        "https://join-across-head.test/",
        "<!doctype html><title>original</title><body>unchanged</body>",
    );
    vm.eval(r#"
        const root = document.documentElement;
        const head = document.head;
        const title = head.firstChild;
        const meta = document.createElement("meta");
        const style = document.createElement("style");
        const selection = getSelection();
        const removed = [];
        function recordRemovals(records) {
            for (const record of records) removed.push(...record.removedNodes);
        }
        const observer = new MutationObserver(recordRemovals);
        const left = document.createElement("div");
        const right = document.createElement("p");
        root.contentEditable = "true";
        root.focus();
        function prepare(inHead, action) {
            left.textContent = "abc";
            right.innerHTML = action === "Backspace" ? "def<br>rest" : "def";
            if (inHead) {
                head.style.display = "block";
                head.replaceChildren(left, title, meta, style, right);
            } else {
                head.style.display = "none";
                root.insertBefore(left, head);
                root.insertBefore(right, document.body);
            }
            removed.length = 0;
            observer.observe(root, {childList:true, subtree:true});
            if (action === "Delete") selection.collapse(left.firstChild, 3);
            else selection.collapse(right.firstChild, 0);
        }
        function check(action) {
            recordRemovals(observer.takeRecords());
            observer.disconnect();
            if (document.head !== head || document.title !== "original" ||
                [head, title, meta, style].some(node => !node.isConnected || removed.includes(node)))
                return "metadata " + root.innerHTML;
            if (left.textContent !== "abcdef" || (action === "Delete" ? right.isConnected : right.innerHTML !== "rest") ||
                !selection.isCollapsed || !left.contains(selection.anchorNode))
                return "join " + root.innerHTML;
            document.execCommand("insertText", false, "X");
            return left.textContent;
        }
    "#).unwrap();
    for in_head in [true, false] {
        for key in ["Backspace", "Delete"] {
            vm.eval(&format!("prepare({in_head}, '{key}')")).unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(
                vm.eval(&format!("check('{key}')")).unwrap(),
                "abcXdef",
                "{key} in head: {in_head}"
            );
        }
    }
    // An explicit selection still deletes the nodes it covers.
    vm.eval(
        r#"
        prepare(true, "Delete");
        selection.setBaseAndExtent(left.firstChild, 2, right.firstChild, 1);
        document.execCommand("delete");
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("head.innerHTML").unwrap(), "<div>abef</div>");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_prepends_the_preceding_paragraph_to_the_original_body() {
    let mut vm = new_parsed_test_vm(
        "https://join-into-body.test/",
        "<!doctype html><title>preserved</title><body id=original></body>",
    );
    vm.eval(r#"
        const root = document.documentElement;
        const body = document.body;
        const sel = getSelection();
        root.contentEditable = "true";
        root.focus();
        const cases = [
            ["def", "abcdef"],
            ["<div>def</div>", "<div>abcdef</div>"],
            ["<br>", "abc"],
            ["def<br>rest", "abcdef<br>rest"],
            ["<p>def</p><p>rest</p>", "<p>abcdef</p><p>rest</p>"],
        ];
        let before, after, paragraph, range, original;
        function setup(i, key) {
            [before, after] = cases[i];
            body.innerHTML = before;
            paragraph = document.createElement("div");
            paragraph.textContent = "abc";
            root.insertBefore(paragraph, body);
            original = root.innerHTML;
            range = document.createRange();
            range.selectNodeContents(paragraph.firstChild);
            let start = body;
            while (start.firstChild && start.firstChild.nodeName !== "BR")
                start = start.firstChild;
            if (key === "Backspace") sel.collapse(start, 0);
            else sel.collapse(paragraph.firstChild, 3);
        }
        function check() {
            if (document.body !== body || body.id !== "original" || body.innerHTML !== after ||
                paragraph.isConnected || document.title !== "preserved")
                return "joined " + root.innerHTML;
            if (!sel.isCollapsed || !body.contains(sel.anchorNode) || range.toString() !== "abc")
                return "caret " + sel.anchorNode + "@" + sel.anchorOffset + " range " + range;
            if (!document.execCommand("undo") || document.body !== body || root.innerHTML !== original)
                return "undo " + root.innerHTML;
            if (!document.execCommand("redo") || document.body !== body || body.innerHTML !== after)
                return "redo " + root.innerHTML;
            document.execCommand("insertText", false, "X");
            return body.innerHTML === after.replace("abc", "abcX") ? "ok" : "typing " + body.innerHTML;
        }
    "#).unwrap();
    let count: usize = vm.eval("cases.length").unwrap().parse().unwrap();
    for key in ["Backspace", "Delete"] {
        for index in 0..count {
            vm.eval(&format!("setup({index}, '{key}')")).unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(vm.eval("check()").unwrap(), "ok", "{key} case {index}");
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_joins_only_the_first_line_of_the_next_block() {
    let mut vm = new_parsed_test_vm(
        "https://join-first-line.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(r#"
        const host = document.querySelector("div");
        const selection = getSelection();
        host.focus();
        const cases = [
          ["normal", "b<br>c", "b", "c"],
          ["normal", '<b id="b"><i>b<br>c</i></b>', '<b id="b"><i>b</i></b>', "<b><i>c</i></b>"],
          ["normal", "b<div>c</div>", "b", "<div>c</div>"],
          ["pre-line", "<b>b\nc</b>", "<b>b</b>", "<b>c</b>"],
          ["pre-wrap", "b🙂\nc", "b🙂", "c"],
          ["pre", "<b>b\n</b>c", "<b>b</b>", "c"],
          ["break-spaces", "<b>b</b>\nc", "<b>b</b>", "c"],
          ["normal", "b\nc", "b\nc", null],
          ["normal", "b<i><br></i>c", "b", "c"],
          ["normal", "<i>b</i><b><br>c</b>", "<i>b</i>", "<b>c</b>"],
          ["normal", 'b<a href="/">d<br>c</a>', 'b<a href="/">d</a>', '<a href="/">c</a>'],
          ["normal", 'b<span contenteditable="false">d<br>c</span>', 'b<span contenteditable="false">d<br>c</span>', null],
          ["pre-wrap", "b\nc\nd", "b", "c\nd"],
        ];
        let left, right, initial, tail, lastChar;
        function prepare(i, action) {
          const [space, markup] = cases[i];
          host.style.whiteSpace = space;
          host.innerHTML = initial = "<div>a</div><div>" + markup + "</div>";
          left = host.firstChild;
          right = host.lastChild;
          let first = right, last = right;
          while (first.firstChild) first = first.firstChild;
          while (last.lastChild) last = last.lastChild;
          lastChar = last.data.slice(-1);
          tail = document.createRange();
          tail.setStart(last, last.length - 1);
          tail.setEnd(last, last.length);
          if (action === "Backspace") selection.collapse(first, 0);
          else if (action === "Delete") selection.collapse(left.firstChild, 1);
          else selection.setBaseAndExtent(left.firstChild, 1, first, 0);
        }
        function check(i) {
          const [, , moved, remaining] = cases[i];
          const result = host.innerHTML;
          if (host.firstChild !== left || left.innerHTML !== "a" + moved ||
              (remaining === null ? right.isConnected :
                  host.lastChild !== right || right.innerHTML !== remaining ||
                  !right.contains(tail.startContainer) || tail.toString() !== lastChar))
            return "join " + result + " range " + tail;
          if (!selection.isCollapsed || selection.anchorNode !== left.firstChild || selection.anchorOffset !== 1)
            return "caret " + result;
          if (!document.execCommand("undo") || host.innerHTML !== initial) return "undo " + host.innerHTML;
          if (!document.execCommand("redo") || host.innerHTML !== result) return "redo " + host.innerHTML;
          return "ok";
        }
    "#).unwrap();
    let count: usize = vm.eval("cases.length").unwrap().parse().unwrap();
    for action in ["Backspace", "Delete", "selection"] {
        let key = if action == "selection" {
            "Delete"
        } else {
            action
        };
        for index in 0..count {
            vm.eval(&format!("prepare({index}, '{action}')")).unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(
                vm.eval(&format!("check({index})")).unwrap(),
                "ok",
                "{action} case {index}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_paragraph_joins_leave_only_the_hidden_tail_in_its_original_wrapper() {
    let mut vm = new_parsed_test_vm(
        "https://join-hidden-tail.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(r#"
        const host = document.querySelector("div");
        const sel = getSelection();
        host.focus();
        const control = '<select style="visibility:hidden"><option>one</option><option selected="">two</option></select>';
        const cases = [
            ["div", "B" + control, "B", control],
            ["span", "B" + control, "B", control],
            ["span", 'B<input style="visibility:hidden">' + control, "B", '<input style="visibility:hidden">' + control],
            ["div", '<b id="bold">B' + control + '</b>', "<b>B</b>", '<b id="bold">' + control + '</b>'],
            ["div", "B" + control + "C", "B" + control + "C", null],
            ["div", "B<select></select>", "B<select></select>", null],
        ];
        let before, first, second, select, option;
        function prepare(i, key) {
            const [tag, markup] = cases[i];
            host.innerHTML = '<div id="a">A</div>' + "\n" + '<' + tag + ' id="b">' + markup + '</' + tag + '>';
            before = host.innerHTML;
            first = host.firstChild;
            second = host.lastChild;
            select = second.querySelector("select");
            option = select.options[1];
            let text = second.firstChild;
            while (text.firstChild) text = text.firstChild;
            if (key === "Delete") sel.collapse(first.firstChild, 1);
            else sel.collapse(text, 0);
        }
        function check(i) {
            const [, , moved, tail] = cases[i];
            if (host.firstChild !== first || first.innerHTML !== "A" + moved ||
                (tail === null ? host.childNodes.length !== 1 :
                  host.childNodes.length !== 2 || host.lastChild !== second || second.innerHTML !== tail) ||
                host.querySelector("select") !== select || option && (select.options[1] !== option || !option.selected))
                return host.innerHTML;
            const after = host.innerHTML;
            if (!document.execCommand("undo") || host.innerHTML !== before) return "undo " + host.innerHTML;
            if (!document.execCommand("redo") || host.innerHTML !== after) return "redo " + host.innerHTML;
            return "ok";
        }
    "#).unwrap();
    let count = vm.eval("cases.length").unwrap().parse::<usize>().unwrap();
    for key in ["Backspace", "Delete"] {
        for index in 0..count {
            vm.eval(&format!("prepare({index}, '{key}')")).unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(
                vm.eval(&format!("check({index})")).unwrap(),
                "ok",
                "{key} case {index}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_preserves_inherited_white_space_when_joining_blocks() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://join-white-space.test/",
            r#"<!doctype html><style>
            .lines { white-space: pre-line }
            pre.styled { white-space: pre }
            [contenteditable] > div:nth-child(2) > .scoped { white-space: pre-wrap }
        </style><div contenteditable></div>"#,
        );
        vm.eval(r#"
            const host = document.querySelector("div");
            const selection = getSelection();
            host.focus();
            const cases = [
              ['<div>a</div><div class="lines">b</div>', 'pre-line', 'SPAN'],
              ['<div style="white-space:pre-wrap">a</div><div>b</div>', 'normal', 'SPAN'],
              ['<div>a</div><div style="white-space:nowrap"><b>b</b></div>', 'nowrap', 'B'],
              ['<div>a</div><div class="lines"><span style="white-space:pre-wrap">b</span></div>', 'pre-wrap', 'SPAN'],
              ['<div>a</div><div><span class="scoped">b</span></div>', 'pre-wrap', 'SPAN'],
              ['<div>a</div><pre><b>b</b></pre>', 'normal', 'B'],
              ['<div>a</div><pre>b</pre>', 'normal', 'DIV'],
              ['<div>a</div><pre class="styled">b</pre>', 'pre', 'SPAN'],
              ['<div class="lines">a</div><div class="lines">b</div>', 'pre-line', 'DIV'],
            ];
            let left, right, incoming, initial;
            function prepare(i, backspace) {
              host.innerHTML = initial = cases[i][0];
              left = host.firstChild;
              right = host.lastChild;
              incoming = right.firstChild.firstChild || right.firstChild;
              if (backspace) selection.collapse(incoming, 0);
              else selection.collapse(left.firstChild, 1);
            }
            function check(i) {
              const [, space, tag] = cases[i];
              const result = host.innerHTML;
              if (right.isConnected || host.firstChild !== left || !left.contains(incoming) ||
                  incoming.parentNode.nodeName !== tag || getComputedStyle(incoming.parentNode).whiteSpace !== space ||
                  host.textContent !== 'ab' || selection.anchorNode !== left.firstChild || selection.anchorOffset !== 1)
                return 'join ' + result;
              if (!document.execCommand('undo') || host.innerHTML !== initial) return 'undo ' + host.innerHTML;
              if (!document.execCommand('redo') || host.innerHTML !== result) return 'redo ' + host.innerHTML;
              return 'ok';
            }
        "#).unwrap();
        let count: usize = vm.eval("cases.length").unwrap().parse().unwrap();
        for index in 0..count {
            vm.eval(&format!("prepare({index}, {})", key == "Backspace"))
                .unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(
                vm.eval(&format!("check({index})")).unwrap(),
                "ok",
                "{key} case {index}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_keeps_block_attributes_when_joining_items() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://list-attributes.test/",
            r#"<!doctype html><ul contenteditable><li style="font-size:10px">a</li><li style="font-weight:bold">b</li></ul>"#,
        );
        vm.eval(
            r#"
            const editor = document.querySelector("ul");
            const [left, right] = editor.children;
            const attrs = [left, right].map(item => item.getAttribute("style"));
            const text = right.firstChild;
            const size = getComputedStyle(right).fontSize;
            editor.focus();
            "#,
        )
        .unwrap();
        vm.eval(if key == "Backspace" {
            "getSelection().collapse(text, 0)"
        } else {
            "getSelection().collapse(left.firstChild, 1)"
        })
        .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval(
                r#"
                left.isConnected && !right.isConnected && left.textContent === "ab" &&
                [left, right].every((item,i) => item.getAttribute("style") === attrs[i]) &&
                getComputedStyle(text.parentNode).fontSize === size
                "#,
            )
            .unwrap(),
            "true",
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_joins_items_across_trailing_breaks() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://list-breaks.test/",
            "<!doctype html><div contenteditable></div>",
        );
        vm.eval(
            r#"
            const host = document.querySelector("div");
            host.focus();
            const selection = getSelection();
            const events = [];
            host.onbeforeinput = event => {
              const [range] = event.getTargetRanges();
              events.push([range.startContainer.nodeName, range.startOffset,
                           range.endContainer.nodeName, range.endOffset].join("/"));
            };
            host.oninput = () => events.push("input");
            let item, visible, incoming;
            function prepare(count, backward) {
              events.length = 0;
              host.innerHTML = "<ol><li>a😀" + "<br>".repeat(count) + "</li><li>bc</li></ol>";
              item = host.querySelector("li");
              visible = item.firstChild.nextSibling;
              incoming = item.nextSibling.firstChild;
              if (backward) selection.collapse(incoming, 0);
              else selection.collapse(item.firstChild, 3);
            }
            "#,
        )
        .unwrap();
        let backward = key == "Backspace";
        let from = if backward { "LI/1" } else { "#text/3" };
        for (count, separator) in [(1, ""), (2, "<br>")] {
            vm.eval(&format!("prepare({count}, {backward})")).unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(
                vm.eval(
                    r#"
                    [events.join(), host.innerHTML, item.lastChild === incoming,
                     selection.isCollapsed, visible.isConnected].join("|")
                    "#,
                )
                .unwrap(),
                format!(
                    "{from}/#text/0,input|<ol><li>a😀{separator}bc</li></ol>|true|true|{}",
                    count == 2
                ),
                "{key} {count}"
            );
        }
        if !backward {
            // A break inside a line or in the final item is a local edit.
            for (html, expected) in [
                (
                    "<ul><li>a<br><br>b</li><li>c</li></ul>",
                    "<ul><li>a<br>b</li><li>c</li></ul>",
                ),
                ("<ul><li>a<br><br></li></ul>", "<ul><li>a<br></li></ul>"),
            ] {
                vm.eval(&format!("host.innerHTML = '{html}'; selection.collapse(host.querySelector('li').firstChild, 1)")).unwrap();
                vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                    .unwrap();
                assert_eq!(vm.eval("host.innerHTML").unwrap(), expected);
            }
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn beforeinput_ranges_end_at_the_incoming_text_when_joining_from_a_nested_list() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://nested-list-range.test/",
            "<!doctype html><div contenteditable></div>",
        );
        vm.eval(
            r##"
            const host = document.querySelector("div");
            host.focus();
            const selection = getSelection();
            let from, to, target;
            function prepare(html) {
              host.innerHTML = html;
              from = host.querySelector("#from").firstChild;
              to = host.querySelector("#to");
              selection.setBaseAndExtent(to, 0, from, 0);
              target = null;
            }
            host.onbeforeinput = event => {
              [target] = event.getTargetRanges();
              event.preventDefault();
            };
            function check(end) {
              return target.startContainer === from && target.startOffset === 0 &&
                     target.endContainer === end && target.endOffset === 0 &&
                     selection.anchorNode === to && selection.focusNode === from;
            }
            "##,
        )
        .unwrap();
        for (html, end) in [
            (
                "<ul><li><ol><li id=from>ab</li></ol></li></ul><ol><li id=to>cd</li></ol>",
                "to.firstChild",
            ),
            (
                "<ul><ol><li id=from>ab</li></ol></ul><ol><li id=to><b>cd</b></li></ol>",
                "to.firstChild.firstChild",
            ),
            (
                "<ul><li><ol><li id=from>ab</li></ol></li><li id=to>cd</li></ul>",
                "to",
            ),
            (
                "<ul><li id=from>ab</li></ul><ol><li id=to>cd</li></ol>",
                "to",
            ),
            (
                "<ul><li><ol><li id=from>ab</li></ol></li></ul><ol><li id=to><b contenteditable=false>cd</b></li></ol>",
                "to",
            ),
        ] {
            vm.eval(&format!("prepare('{html}')")).unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(
                vm.eval(&format!("check({end})")).unwrap(),
                "true",
                "{key} {html}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_keeps_unselected_items_in_their_original_list() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://separate-lists.test/",
            "<!doctype html><div contenteditable></div>",
        );
        vm.eval(
            r#"
            const host = document.querySelector("div");
            host.focus();
            const selection = getSelection();
            let first, second, tail;
            function prepare(left, right) {
              host.innerHTML = "<ol>" + left + "</ol><ol start=7>" + right + "</ol>";
              first = host.firstChild;
              second = host.lastChild;
              tail = second.lastChild;
            }
            function check() {
              return [host.innerHTML, first === host.firstChild, second === host.lastChild,
                      tail.parentNode === second, selection.isCollapsed,
                      selection.anchorNode === first.firstChild.firstChild,
                      selection.anchorOffset].join("|");
            }
            prepare("<li>ab</li>", "<li>cd</li><li>ef</li>");
            selection.setBaseAndExtent(first.firstChild.firstChild, 2, second.firstChild, 0);
            "#,
        )
        .unwrap();
        let press = |vm: &mut StandaloneScriptVmHarness| {
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
        };
        press(&mut vm);
        assert_eq!(
            vm.eval("check()").unwrap(),
            r#"<ol><li>abcd</li></ol><ol start="7"><li>ef</li></ol>|true|true|true|true|true|2"#,
            "{key}"
        );
        vm.eval(
            r#"
            prepare("<li>ab</li><li>cd</li>", "<li>ef</li>");
            selection.setBaseAndExtent(first.firstChild.firstChild, 2, first.lastChild.firstChild, 2);
            "#,
        )
        .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval("check()").unwrap(),
            r#"<ol><li>ab</li></ol><ol start="7"><li>ef</li></ol>|true|true|true|true|true|2"#,
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_keeps_the_cleared_sublist_under_a_sibling_item() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://cleared-sublist.test/",
            "<!doctype html><div contenteditable></div>",
        );
        vm.eval(
            r#"
            const host = document.querySelector("div");
            host.focus();
            const selection = getSelection();
            function prepare(html) {
              host.innerHTML = html;
              const from = host.querySelector("li").firstChild;
              const to = host.querySelector("ul li").firstChild;
              selection.setBaseAndExtent(from, 0, to, to.length);
            }
            prepare("<ol><li>abc</li><li value=7><ul><li>def</li></ul></li></ol>");
            const parent = host.firstChild.lastChild;
            const item = parent.firstChild.firstChild;
            "#,
        )
        .unwrap();
        let press = |vm: &mut StandaloneScriptVmHarness| {
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
        };
        press(&mut vm);
        assert_eq!(
            vm.eval(
                r#"
                [host.innerHTML, host.firstChild.firstChild === parent,
                 item.isConnected, selection.isCollapsed, selection.anchorNode === item,
                 selection.anchorOffset].join("|")
                "#,
            )
            .unwrap(),
            r#"<ol><li value="7"><ul><li><br></li></ul></li></ol>|true|true|true|true|0"#,
            "{key}"
        );
        // A direct sublist has no sibling item to retain.
        vm.eval("prepare('<ol><li>abc</li><ul><li>def</li></ul></ol>')")
            .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval("host.innerHTML").unwrap(),
            "<ol><li><br></li></ol>",
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_preserves_the_unselected_nested_list_and_its_caret() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://nested-list.test/",
            "<!doctype html><div contenteditable></div>",
        );
        vm.eval(
            r##"
            const host = document.querySelector("div");
            host.focus();
            const selection = getSelection();
            const events = [];
            host.onbeforeinput = event => {
              const [range] = event.getTargetRanges();
              events.push([range.startContainer.nodeName, range.startOffset,
                           range.endContainer.nodeName, range.endOffset].join("/"));
            };
            host.oninput = () => events.push("input");
            function select(html) {
              host.innerHTML = html;
              events.length = 0;
              const from = host.querySelector("#from").firstChild;
              const item = host.querySelector("#to");
              const list = item.parentNode;
              const text = item.firstChild;
              selection.setBaseAndExtent(item, 0, from, 0);
              return () => [
                events.join(), host.innerHTML, item.parentNode === list,
                item.isConnected, text === item.firstChild, selection.isCollapsed,
                selection.anchorNode === text, selection.anchorOffset
              ].join("|");
            }
            let result = select("<ul><li id=from>ab</li></ul><ol start=4><li><ul><li id=to>cd</li></ul></li></ol>");
            const outer = host.lastChild;
            "##,
        )
        .unwrap();
        let press = |vm: &mut StandaloneScriptVmHarness| {
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
        };
        press(&mut vm);
        assert_eq!(
            vm.eval("host.firstChild === outer && result()").unwrap(),
            r#"#text/0/LI/0,input|<ol start="4"><li><ul><li id="to">cd</li></ul></li></ol>|true|true|true|true|true|0"#,
            "{key}"
        );
        vm.eval(
            r#"
            result = select("<ul><li>one</li><li id=from>two</li><ol><li>three</li><li id=to>four</li></ol></ul>");
            "#,
        )
        .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval("result()").unwrap(),
            r#"#text/0/LI/0,input|<ul><li>one</li><ol><li id="to">four</li></ol></ul>|true|true|true|true|true|0"#,
            "{key}"
        );
        vm.eval(
            r#"
            host.innerHTML = "<ol><li>ab</li></ol><ul><li><ol><li>cd</li></ol></li></ul>";
            selection.setBaseAndExtent(host.querySelector("li").firstChild, 0,
                                       host.querySelector("ul ol li").firstChild, 2);
            "#,
        )
        .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval("host.innerHTML").unwrap(),
            "<ol><li><br></li></ol>",
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_joins_only_the_first_line_of_a_multiline_list_item() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://list-line.test/",
            "<!doctype html><div contenteditable></div>",
        );
        vm.eval(
            r##"
            const host = document.querySelector("div");
            const selection = getSelection();
            const events = [];
            host.focus();
            function prepare(html) {
              host.innerHTML = html;
              events.length = 0;
              const right = host.querySelector("#right");
              const tail = right.lastChild;
              const left = host.querySelector("#left");
              const head = right.firstChild;
              return () => [
                events.join(), left.textContent, left.lastChild === head,
                right.isConnected, right.firstChild === tail, right.innerHTML,
                selection.isCollapsed, selection.anchorNode === left.firstChild,
                selection.anchorOffset
              ].join("|");
            }
            host.onbeforeinput = event => {
              const [range] = event.getTargetRanges();
              events.push([range.startContainer.nodeName, range.startOffset,
                           range.endContainer.nodeName, range.endOffset].join("/"));
            };
            host.oninput = () => events.push("input");
            let result = prepare('<ul><li id=left>ab</li><li id=right>cd<br><i>ef</i></li></ul>');
            "##,
        )
        .unwrap();
        let backward = key == "Backspace";
        vm.eval(if backward {
            "selection.collapse(host.querySelector('#right').firstChild, 0)"
        } else {
            "selection.collapse(host.querySelector('#left').firstChild, 2)"
        })
        .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        let from = if backward { "LI/1" } else { "#text/2" };
        assert_eq!(
            vm.eval("result()").unwrap(),
            format!("{from}/#text/0,input|abcd|true|true|true|<i>ef</i>|true|true|2"),
            "{key}"
        );
        vm.eval(
            r##"
            result = prepare('<ol><li id=left>ab</li></ol><ol><li><ul><li id=right>cd<br><i>ef</i></li></ul></li></ol>');
            const outer = host.lastChild;
            selection.setBaseAndExtent(host.querySelector("#left").firstChild, 2,
                                       host.querySelector("#right"), 0);
            "##,
        )
        .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("host.children.length === 2 && host.lastChild === outer && result()")
                .unwrap(),
            "#text/2/LI/0,input|abcd|true|true|true|<i>ef</i>|true|true|2",
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_keeps_the_item_after_a_fully_selected_term() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://delete-term.test/",
            "<!doctype html><div contenteditable></div>",
        );
        vm.eval(
            r#"
            const host = document.querySelector("div");
            const selection = getSelection();
            host.focus();
            let item, start;
            const events = [];
            host.onbeforeinput = event => {
              const [range] = event.getTargetRanges();
              events.push(range.startContainer === start && range.startOffset === 0 &&
                          range.endContainer === item && range.endOffset === 0);
            };
            host.oninput = () => events.push("input");
            function selectTerm(before, after) {
              host.innerHTML = before + after;
              start = host.firstChild.lastChild.firstChild;
              item = host.lastChild.firstChild;
              events.length = 0;
              selection.setBaseAndExtent(item, 0, start, 0);
            }
            function result() {
              return [events.join(), host.innerHTML, item === host.lastChild.firstChild,
                      selection.isCollapsed && selection.anchorNode === item.firstChild &&
                      selection.anchorOffset === 0].join("|");
            }
            "#,
        )
        .unwrap();
        let press = |vm: &mut StandaloneScriptVmHarness| {
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
        };
        for (before, after, expected) in [
            (
                "<dl><dt>A</dt><dt>B</dt></dl>",
                "<dl><dd>C</dd><dt>D</dt></dl>",
                "<dl><dt>A</dt></dl><dl><dd>C</dd><dt>D</dt></dl>",
            ),
            (
                "<dl><dt>B</dt></dl>",
                "<ol><li>C</li></ol>",
                "<ol><li>C</li></ol>",
            ),
            (
                "<dl><dt>B</dt></dl>",
                "<ul><li>C</li></ul>",
                "<ul><li>C</li></ul>",
            ),
        ] {
            vm.eval(&format!("selectTerm('{before}', '{after}')"))
                .unwrap();
            press(&mut vm);
            assert_eq!(
                vm.eval("result()").unwrap(),
                format!("true,input|{expected}|true|true"),
                "{key} {after}"
            );
            vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
                .unwrap();
            assert_eq!(vm.eval("item.textContent").unwrap(), "xC", "{key} {after}");
        }
        vm.eval(
            r#"
            selectTerm("<dl><dt>AB</dt></dl>", "<dl><dd>C</dd></dl>");
            selection.setBaseAndExtent(start, 1, item, 0);
            "#,
        )
        .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval("host.innerHTML").unwrap(),
            "<dl><dt>AC</dt></dl>",
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_clears_the_selected_final_list_item() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://last-list-item.test/",
            "<!doctype html><div contenteditable></div>",
        );
        vm.eval(
            r#"
            const host = document.querySelector("div");
            const selection = getSelection();
            const events = [];
            host.focus();
            function select(node) {
              const index = Array.prototype.indexOf.call(node.parentNode.childNodes, node);
              selection.setBaseAndExtent(node.parentNode, index + 1, node.parentNode, index);
            }
            host.onbeforeinput = event => {
              const [range] = event.getTargetRanges();
              events.push([range.startContainer.nodeName, range.startOffset,
                           range.endContainer.nodeName, range.endOffset].join("/"));
            };
            host.oninput = () => events.push("input");
            host.innerHTML = "<ol><li>one</li><li value=4>two😀</li></ol>";
            const last = host.querySelector("li:last-child");
            select(last);
            host.addEventListener("beforeinput", event => event.preventDefault(), { once: true });
            "#,
        )
        .unwrap();
        let press = |vm: &mut StandaloneScriptVmHarness| {
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
        };
        press(&mut vm);
        assert_eq!(
            vm.eval("events.join() + '|' + last.textContent").unwrap(),
            "#text/0/#text/5|two😀",
        );
        press(&mut vm);
        assert_eq!(
            vm.eval(
                r#"
                [events.join(), host.innerHTML, last.isConnected, selection.isCollapsed,
                 selection.anchorNode === last, selection.anchorOffset].join("|")
                "#,
            )
            .unwrap(),
            r#"#text/0/#text/5,#text/0/#text/5,input|<ol><li>one</li><li value="4"><br></li></ol>|true|true|true|0"#,
            "{key}"
        );
        vm.eval(
            r#"
            events.length = 0;
            host.innerHTML = "<ul><li><ol><li>abc</li></ol></li></ul>";
            select(host.querySelector("ol"));
            "#,
        )
        .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval("events.join() + '|' + host.innerHTML").unwrap(),
            "#text/0/#text/3,input|<ul><li><ol><li><br></li></ol></li></ul>",
            "{key}"
        );
        vm.eval(
            r#"
            events.length = 0;
            host.innerHTML = "<ul><li>first</li><li>last</li></ul>";
            const list = host.firstChild;
            select(list.lastChild);
            host.addEventListener("beforeinput", () => select(list.firstChild), { once: true });
            "#,
        )
        .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval("events.join() + '|' + host.innerHTML").unwrap(),
            "#text/0/#text/4,input|<ul><li>last</li></ul>",
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_preserves_a_selected_list_containing_noneditable_items() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://list-selection.test/",
            "<!doctype html><div contenteditable><ul id=items></ul></div>",
        );
        vm.eval(
            r#"
            const host = document.querySelector("div");
            const list = host.firstChild;
            const selection = getSelection();
            const events = [];
            host.focus();
            function select(items) {
              events.length = 0;
              list.innerHTML = items;
              selection.setBaseAndExtent(host, 1, host, 0);
            }
            host.onbeforeinput = event => {
              const [range] = event.getTargetRanges();
              events.push([range.startContainer.nodeName, range.startOffset,
                           range.endContainer.nodeName, range.endOffset].join("/"));
            };
            host.oninput = () => events.push("input");
            const locked = '<li contenteditable="false">xyz</li>';
            select('<li value="4"><b>abc</b></li>' + locked + '<li>😀</li>');
            const first = list.firstChild;
            const island = first.nextSibling;
            host.addEventListener("beforeinput", event => event.preventDefault(), { once: true });
            "#,
        )
        .unwrap();
        let press = |vm: &mut StandaloneScriptVmHarness| {
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
        };
        press(&mut vm);
        assert_eq!(
            vm.eval("island.isConnected && list.childNodes.length === 3 && events.join()")
                .unwrap(),
            "#text/0/#text/2",
            "{key}"
        );
        press(&mut vm);
        assert_eq!(
            vm.eval(
                r#"
                [events.join(), host.firstChild === list, first === list.firstChild,
                 list.innerHTML, island.textContent, selection.anchorNode === first,
                 selection.anchorOffset].join("|")
                "#,
            )
            .unwrap(),
            r#"#text/0/#text/2,#text/0/#text/2,input|true|true|<li value="4"><br></li>|xyz|true|0"#,
            "{key}"
        );
        vm.eval("select(locked); const only = list.firstChild")
            .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval(
                r#"
                [events.join(), list.isConnected, only.isConnected, only.textContent,
                 list.innerHTML, selection.anchorNode === list.firstChild].join("|")
                "#,
            )
            .unwrap(),
            "UL/0/UL/1,input|true|false|xyz|<li><br></li>|true",
            "{key}"
        );
        vm.eval(
            r#"
            select(locked + "<li>abc</li>");
            const last = list.lastChild;
            host.addEventListener("beforeinput", () => {
              selection.setBaseAndExtent(last.firstChild, 0, last.firstChild, 1);
            }, { once: true });
            "#,
        )
        .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval("events.join() + '|' + list.innerHTML").unwrap(),
            r#"UL/0/#text/3,input|<li contenteditable="false">xyz</li><li>bc</li>"#,
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_replaces_a_selected_empty_list_in_its_parent() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://selected-empty-list.test/",
            "<!doctype html><div contenteditable><div>  <ul><li><br></li></ul>  </div></div>",
        );
        vm.eval(
            r#"
            const host = document.querySelector("div");
            const block = host.firstChild;
            const list = block.querySelector("ul");
            const selection = getSelection();
            const events = [];
            host.focus();
            selection.setBaseAndExtent(block, 3, block, 0);
            host.onbeforeinput = event => {
              const [range] = event.getTargetRanges();
              events.push([range.startContainer === block, range.startOffset,
                           range.endContainer === block, range.endOffset].join("/"));
            };
            host.oninput = () => events.push("input");
            host.addEventListener("beforeinput", event => event.preventDefault(), { once: true });
            "#,
        )
        .unwrap();
        let press = |vm: &mut StandaloneScriptVmHarness| {
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
        };
        press(&mut vm);
        assert_eq!(
            vm.eval("list.isConnected && block.childNodes.length === 3 && events.join()")
                .unwrap(),
            "true/0/true/3",
            "{key}"
        );
        press(&mut vm);
        assert_eq!(
            vm.eval(
                r#"
                [events.join(), host.innerHTML, selection.isCollapsed,
                 selection.anchorNode === block, selection.anchorOffset].join("|")
                "#,
            )
            .unwrap(),
            "true/0/true/3,true/0/true/3,input|<div><br></div>|true|true|0",
            "{key}"
        );
        vm.eval(
            r#"
            host.innerHTML = "<ol><li>one</li><ul><li><br></li></ul><li>two</li></ol>";
            const outer = host.firstChild;
            const first = outer.firstChild, last = outer.lastChild;
            selection.setBaseAndExtent(outer, 1, outer, 2);
            "#,
        )
        .unwrap();
        press(&mut vm);
        assert_eq!(
            vm.eval(
                r#"
                first === outer.firstChild && last === outer.lastChild &&
                  selection.anchorNode === outer.children[1] && selection.anchorOffset === 0 &&
                  outer.innerHTML
                "#,
            )
            .unwrap(),
            "<li>one</li><li><br></li><li>two</li>",
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_replaces_only_the_empty_nested_list() {
    for key in ["Backspace", "Delete"] {
        let mut vm = new_parsed_test_vm(
            "https://empty-list.test/",
            "<!doctype html><ol contenteditable><li>one</li><li><ul><li><br></li></ul></li><li>two</li></ol>",
        );
        vm.eval(
            r#"
            const host = document.querySelector("ol");
            const list = host.querySelector("ul");
            const parent = list.parentNode;
            const events = [];
            host.focus();
            getSelection().collapse(list.firstChild, 0);
            host.onbeforeinput = e => {
              const [target] = e.getTargetRanges();
              events.push(target.startContainer === parent && target.startOffset === 0 &&
                          target.endContainer === parent && target.endOffset === 1);
            };
            host.oninput = () => events.push("input");
            host.addEventListener("beforeinput", e => e.preventDefault(), { once: true });
            "#,
        )
        .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("list.isConnected && events.join()").unwrap(),
            "true"
        );
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval(
                r#"
                [events.join(), host.innerHTML, getSelection().anchorNode === parent,
                 getSelection().anchorOffset].join("|")
                "#,
            )
            .unwrap(),
            "true,true,input|<li>one</li><li><br></li><li>two</li>|true|0",
            "{key}"
        );
        vm.eval("host.innerHTML = '<dl><dd></dd></dl>'; getSelection().collapse(host.querySelector('dd'), 0)")
            .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("host.isConnected && getSelection().anchorNode === host.firstChild && host.innerHTML").unwrap(),
            "<li><br></li>",
            "{key}"
        );
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("host.isConnected && host.firstChild.localName")
                .unwrap(),
            "li",
            "{key}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_joins_the_only_empty_paragraph_into_its_host() {
    let mut vm = new_parsed_test_vm(
        "https://empty-paragraph.test/",
        "<!doctype html><div contenteditable><h1>A</h1></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        const block = host.firstChild;
        const selection = getSelection();
        host.focus();
        selection.collapse(block.firstChild, 1);
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("host.innerHTML").unwrap(), "<h1><br></h1>");
    vm.eval(
        r#"
        const events = [];
        host.onbeforeinput = event => {
          const [range] = event.getTargetRanges();
          events.push(range.startContainer === host && range.startOffset === 0 &&
                      range.endContainer === block && range.endOffset === 1);
        };
        host.oninput = event => events.push(event.inputType);
        host.addEventListener("beforeinput", event => event.preventDefault(), { once: true });
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("host.innerHTML").unwrap(), "<h1><br></h1>");
    vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
          host.onbeforeinput = host.oninput = null;
          [events.join(), host.innerHTML, selection.isCollapsed,
           selection.anchorNode === host, selection.anchorOffset].join("|")
        "#
        )
        .unwrap(),
        "true,true,deleteContentBackward|<br>|true|true|0"
    );
    for html in [
        "<p><br></p><p>next</p>",
        "<p><br><br></p>",
        "<p>text</p>",
        r#"<p><br contenteditable="false"></p>"#,
    ] {
        vm.eval(&format!(
            "host.innerHTML = '{html}'; selection.collapse(host.firstChild, 0)"
        ))
        .unwrap();
        vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("host.innerHTML").unwrap(), html);
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_preserves_the_child_after_an_empty_line() {
    for (key, select) in [
        ("Backspace", "selection.collapse(text, 0)"),
        ("Delete", "selection.collapse(host, 2)"),
        ("Backspace", "selection.setBaseAndExtent(host, 3, text, 0)"),
        ("Delete", "selection.setBaseAndExtent(text, 0, host, 3)"),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://empty-line.test/",
            "<!doctype html><div contenteditable>one<br><br><p>two<br>three</p></div>",
        );
        vm.eval(
            r#"
            const host = document.querySelector("div");
            const block = host.lastChild;
            const text = block.firstChild;
            const selection = getSelection();
            const events = [];
            host.focus();
            host.onbeforeinput = e => {
              const [range] = e.getTargetRanges();
              events.push(range.startContainer === host && range.startOffset === 2 &&
                          range.endContainer === host && range.endOffset === 3);
            };
            host.addEventListener("beforeinput", e => e.preventDefault(), { once: true });
            "#,
        )
        .unwrap();
        vm.eval(select).unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("host.innerHTML").unwrap(),
            "one<br><br><p>two<br>three</p>"
        );
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval(
                r#"
                host.onbeforeinput = null;
                [events.join(), block.contains(selection.anchorNode), text === block.firstChild,
                 document.execCommand("insertText", false, "X"), host.innerHTML].join("|")
            "#
            )
            .unwrap(),
            "true,true|true|true|true|one<br><p>Xtwo<br>three</p>",
            "{key} after {select}"
        );
    }
}

#[test]
fn exec_command_delete_preserves_the_child_across_an_empty_line_boundary() {
    let mut vm = new_parsed_test_vm(
        "https://selected-line-boundary.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  box.focus();
  const sel = getSelection(), failures = [];
  for (const command of ["delete", "forwardDelete"]) {
    for (const [prefix, remaining] of [
      ["one<br><br>", "one<br>"],
      ["one<br><br><br>", "one<br><br>"],
      ["one<br><b><br></b>", "one<br>"],
      ["<br>", ""]
    ]) {
      box.innerHTML = prefix + "<p>two<br>three</p>";
      const initial = box.innerHTML;
      const block = box.lastChild, text = block.firstChild, offset = box.childNodes.length - 1;
      if (command === "delete") sel.setBaseAndExtent(box, offset, text, 0);
      else sel.setBaseAndExtent(text, 0, box, offset);
      const expected = remaining + "<p>two<br>three</p>";
      if (!document.execCommand(command) || box.innerHTML !== expected || box.lastChild !== block ||
          block.firstChild !== text || !sel.isCollapsed || !block.contains(sel.anchorNode) ||
          sel.anchorOffset !== 0) {
        failures.push([command, prefix, box.innerHTML, sel.anchorNode.nodeName, sel.anchorOffset]);
        continue;
      }
      if (!document.execCommand("insertText", false, "X") ||
          box.innerHTML !== remaining + "<p>Xtwo<br>three</p>" ||
          !document.execCommand("undo") || box.innerHTML !== expected ||
          !document.execCommand("undo") || box.innerHTML !== initial ||
          !document.execCommand("redo") || box.innerHTML !== expected)
        failures.push(["typing or history", command, prefix, box.innerHTML]);
    }
    box.innerHTML = "one<br><p>two</p>";
    sel.setBaseAndExtent(box, 2, box.lastChild.firstChild, 0);
    if (!document.execCommand(command) || box.innerHTML !== "onetwo")
      failures.push(["join", command, box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("deleting an empty line at a selected paragraph boundary");
    assert_eq!(result, "[]");
}

#[cfg(feature = "devtools")]
#[test]
fn beforeinput_ranges_distinguish_deleting_lines_from_replacing_them() {
    let mut vm = new_parsed_test_vm(
        "https://replace-lines.test/",
        "<!doctype html><div contenteditable style='white-space:pre'></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        const selection = getSelection();
        host.focus();
        const events = [];
        function selectLines(offset) {
          host.innerHTML = "a\nabc\n<div>def<br>ghi</div>";
          selection.setBaseAndExtent(host.lastChild.firstChild, offset, host.firstChild, 2);
        }
        host.onbeforeinput = e => {
          const [range] = e.getTargetRanges();
          events.push([range.startContainer === host.firstChild, range.startOffset,
                       range.endContainer === host ? "host" :
                       range.endContainer === host.lastChild.firstChild ? "text" : "other",
                       range.endOffset].join(":"));
        };
        selectLines(0);
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "Delete", "Delete", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("[events.pop(), host.innerHTML, host.lastChild.contains(selection.anchorNode)].join('|')").unwrap(),
        "true:2:host:1|a\n<div>def<br>ghi</div>|true"
    );
    vm.eval("selectLines(0)").unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("[events.pop(), host.innerHTML].join('|')").unwrap(),
        "true:2:text:0|a\n<div>xdef<br>ghi</div>"
    );
    vm.eval("selectLines(1)").unwrap();
    vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("[events.pop(), host.innerHTML].join('|')").unwrap(),
        "true:2:text:1|a\n<div>ef<br>ghi</div>"
    );
}

#[test]
fn exec_command_delete_only_joins_the_child_when_a_line_prefix_remains() {
    let mut vm = new_storage_html_test_vm("https://delete-preceding-lines.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const host = document.createElement("div");
          host.contentEditable = "true";
          document.body.append(host);
          host.focus();
          const selection = getSelection();
          const results = [];
          for (const command of ["delete", "forwardDelete", "insertText"]) {
            host.innerHTML = "<br>abc<br><div>def<br>ghi</div>";
            const block = host.lastChild;
            selection.setBaseAndExtent(host.childNodes[1], 0, block.firstChild, 1);
            document.execCommand(command, false, "X");
            if (command !== "insertText") document.execCommand("insertText", false, "X");
            results.push(block === host.lastChild && host.innerHTML);
          }
          host.innerHTML = "abc<br><div>def<br>ghi</div>";
          selection.setBaseAndExtent(host.firstChild, 1, host.lastChild.firstChild, 1);
          document.execCommand("delete");
          results.push(host.innerHTML);
          return results.join("|");
        })()
    "#,
        )
        .unwrap();
    let kept = "<br><div>Xef<br>ghi</div>";
    assert_eq!(result, format!("{kept}|{kept}|{kept}|aef<div>ghi</div>"));
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_word_deletion_keeps_ranges_and_input_types_in_sync() {
    let mut vm = new_parsed_test_vm(
        "https://word-deletion.test/",
        "<!doctype html><p contenteditable>hel<i>lo wo</i><b>rld</b></p>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector('p');
        const selection = getSelection();
        const log = [];
        editor.focus();
        selection.collapse(editor, 3);
        editor.addEventListener('beforeinput', e => {
          const [target] = e.getTargetRanges();
          log.push([e.inputType, target.startContainer.data, target.startOffset,
                    target.endContainer.data, target.endOffset].join('/'));
        });
        editor.addEventListener('input', e => log.push(e.inputType));
        "#,
    )
    .unwrap();
    let modifier = if cfg!(target_os = "macos") { 1 } else { 2 };
    vm.dispatch_key_event(
        "keydown",
        "Backspace",
        "Backspace",
        "",
        modifier,
        false,
        false,
    )
    .unwrap();
    assert_eq!(
        vm.eval("[...log, editor.innerHTML].join('|')").unwrap(),
        "deleteWordBackward/lo wo/3/rld/3|deleteWordBackward|hel<i>lo&nbsp;</i>"
    );
    for (white_space, end) in [("normal", 10), ("pre", 7)] {
        vm.eval(&format!(
            "log.length = 0; editor.style.whiteSpace = '{white_space}'; editor.textContent = 'abc def   '; selection.collapse(editor.firstChild, 4);"
        ))
        .unwrap();
        vm.dispatch_key_event("keydown", "Delete", "Delete", "", modifier, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("log.join('|')").unwrap(),
            format!("deleteWordForward/abc def   /4/abc def   /{end}|deleteWordForward")
        );
    }
    vm.eval("editor.style.whiteSpace = 'normal';").unwrap();
    vm.eval(
        r#"
        log.length = 0;
        editor.textContent = 'café house';
        selection.collapse(editor.firstChild, 0);
        editor.addEventListener('beforeinput', () => selection.collapse(editor.firstChild, 5), {once:true});
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "Delete", "Delete", "", modifier, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("[...log, editor.textContent.trim()].join('|')")
            .unwrap(),
        "deleteWordForward/café house/0/café house/4|deleteWordForward|café"
    );
    vm.eval(
        r#"
        log.length = 0;
        editor.textContent = 'words';
        selection.setBaseAndExtent(editor.firstChild, 3, editor.firstChild, 1);
        "#,
    )
    .unwrap();
    vm.dispatch_key_event(
        "keydown",
        "Backspace",
        "Backspace",
        "",
        modifier,
        false,
        false,
    )
    .unwrap();
    assert_eq!(
        vm.eval("[...log, editor.textContent].join('|')").unwrap(),
        "deleteContentBackward/words/1/words/3|deleteContentBackward|wds"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_editing_ignores_hosts_without_a_live_selection() {
    let mut vm = new_parsed_test_vm(
        "https://empty-keyboard-selection.test/",
        "<!doctype html><div contenteditable>abc<br></div><input>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        const selection = getSelection();
        const edits = [];
        for (const kind of ["beforeinput", "textInput", "input"]) {
          document.addEventListener(kind, e => edits.push(e.type));
        }
        let keys = 0;
        editor.addEventListener("keydown", () => keys++);
        editor.focus();
        selection.removeAllRanges();
    "#,
    )
    .unwrap();
    for (key, code, text, modifiers) in [
        ("x", "KeyX", "x", 0),
        ("Backspace", "Backspace", "", 0),
        ("Delete", "Delete", "", 0),
        ("Enter", "Enter", "\r", 0),
        ("Enter", "Enter", "\r", 8),
    ] {
        vm.dispatch_key_event(
            "keydown",
            key,
            code,
            text,
            modifiers,
            false,
            !text.is_empty(),
        )
        .unwrap();
        assert_eq!(
            vm.eval("[document.activeElement === editor, selection.rangeCount, editor.innerHTML, ...edits].join('|')").unwrap(),
            "true|0|abc<br>", "{key} modifiers={modifiers}"
        );
    }
    assert_eq!(vm.eval("keys").unwrap(), "5");

    vm.eval(
        r#"
        selection.collapse(editor.firstChild, 1);
        editor.addEventListener("beforeinput", () => selection.removeAllRanges(), { once: true });
    "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("[editor.innerHTML, edits.includes('input')].join('|')")
            .unwrap(),
        "abc<br>|false"
    );

    vm.eval(r#"
        edits.length = 0;
        editor.addEventListener("keydown", () => selection.collapse(editor.firstChild, 1), { once: true });
    "#).unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("[editor.innerHTML, edits.includes('input')].join('|')")
            .unwrap(),
        "axbc<br>|true"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn beforeinput_ranges_include_trimmed_spaces_at_edit_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://target-range-whitespace.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(r#"
        const editor = document.querySelector("div");
        editor.focus();
        const sel = getSelection();
        let reported;
        editor.addEventListener("beforeinput", event => {
          const [range] = event.getTargetRanges();
          reported = [range.startContainer === editor.firstChild.firstChild, range.startOffset,
                      range.endContainer === editor.lastChild.firstChild, range.endOffset].join("/");
          event.preventDefault();
        });
        function prepare(html, start, end) {
          editor.innerHTML = html;
          reported = "";
          if (start < 0) {
            sel.collapse(editor.lastChild.firstChild, end);
          } else {
            sel.setBaseAndExtent(editor.lastChild.firstChild, end, editor.firstChild.firstChild, start);
          }
        }
        function snapshot() {
          return [editor.innerHTML, sel.anchorOffset, sel.focusOffset, sel.isCollapsed].join("|");
        }
    "#).unwrap();
    for (key, html, start, end, expected) in [
        ("Backspace", "<p> abc</p>", 2, 2, "true/0/true/2"),
        ("Delete", "<p>abc </p>", 2, 2, "true/2/true/4"),
        ("Delete", "<pre>abc </pre>", 2, 2, "true/2/true/3"),
        ("Delete", "<p>abc d</p>", 2, 2, "true/2/true/3"),
        ("Delete", "<p>abc&nbsp;</p>", 2, 2, "true/2/true/3"),
        ("Delete", "<p>abc <br>def</p>", 4, 4, "false/1/false/2"),
        (
            "Backspace",
            "<p>abc   </p><pre>   def</pre>",
            -1,
            0,
            "true/6/true/0",
        ),
        (
            "Backspace",
            "<p>abc   </p><p>   def</p>",
            -1,
            0,
            "true/3/true/3",
        ),
        (
            "Backspace",
            "<p>abc   </p><p>   def</p>",
            6,
            0,
            "true/3/true/3",
        ),
        (
            "Delete",
            "<pre>abc   </pre><p>   def</p>",
            6,
            0,
            "true/6/true/3",
        ),
        ("x", "<p>😀   </p><p>  def</p>", 5, 0, "true/2/true/2"),
    ] {
        vm.eval(&format!("prepare('{html}', {start}, {end})"))
            .unwrap();
        let before = vm.eval("snapshot()").unwrap();
        let (code, text) = if key == "x" { ("KeyX", "x") } else { (key, "") };
        vm.dispatch_key_event("keydown", key, code, text, 0, false, !text.is_empty())
            .unwrap();
        assert_eq!(vm.eval("reported").unwrap(), expected, "{key} at {html}");
        assert_eq!(vm.eval("snapshot()").unwrap(), before, "{key} at {html}");
    }
}

#[cfg(feature = "devtools")]
#[test]
fn deletion_ranges_span_the_preserved_line_break_and_collapsed_spaces() {
    let mut vm = new_parsed_test_vm(
        "https://delete-newline.test/",
        "<!doctype html><div contenteditable><p></p></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        const line = editor.firstChild;
        const sel = getSelection();
        editor.focus();
        let cancel, reported;
        function prepare(mode, value, offset) {
            editor.style.whiteSpace = mode;
            line.textContent = value;
            sel.collapse(line.firstChild, offset);
            cancel = true;
            reported = "";
        }
        editor.onbeforeinput = event => {
            const [r] = event.getTargetRanges();
            if (r.startContainer === line.firstChild && r.endContainer === line.firstChild)
                reported = r.startOffset + "-" + r.endOffset;
            if (cancel) event.preventDefault();
        };
    "#,
    )
    .unwrap();
    for (key, mode, text, caret, from, to) in [
        ("Delete", "nowrap", "f\nbar", 0, 0, 2),
        ("Delete", "normal", "f \r\n\t bar", 0, 0, 6),
        ("Delete", "normal", "xf\nbar", 1, 1, 2),
        ("Delete", "pre-line", "f\nbar", 0, 0, 1),
        ("Delete", "pre-line", "abc \ndef", 3, 3, 5),
        ("Backspace", "pre-line", "abc\n def", 5, 3, 5),
        ("Delete", "pre-line", "abc \n def", 3, 3, 6),
        ("Backspace", "pre-line", "abc \n def", 6, 3, 6),
        ("Delete", "pre-line", "abc \n \n def", 3, 3, 6),
        ("Backspace", "pre-line", "abc \n \n def", 8, 5, 8),
        ("Delete", "pre-line", "abc  \r\n  def", 3, 3, 9),
        ("Backspace", "pre-line", "abc  \r\n  def", 9, 3, 9),
        ("Delete", "pre-line", "abc def", 3, 3, 4),
        ("Backspace", "pre-wrap", "abc \n def", 6, 5, 6),
    ] {
        let case = format!("{key} {mode} {text:?} at {caret}");
        vm.eval(&format!(r#"prepare("{mode}", {text:?}, {caret})"#))
            .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("reported").unwrap(),
            format!("{from}-{to}"),
            "{case}"
        );
        assert_eq!(vm.eval("line.textContent").unwrap(), text, "{case}");
        assert_eq!(
            vm.eval("sel.anchorOffset").unwrap(),
            caret.to_string(),
            "{case}"
        );
        vm.eval("cancel = false; reported = ''").unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("reported").unwrap(),
            format!("{from}-{to}"),
            "{case}"
        );
        assert_eq!(
            vm.eval("line.textContent").unwrap(),
            format!("{}{}", &text[..from], &text[to..]),
            "{case}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn deleting_a_line_break_preserves_the_preceding_space_and_trims_the_next_line() {
    let mut vm = new_parsed_test_vm(
        "https://delete-break-spaces.test/",
        "<!doctype html><div contenteditable><p></p></div>",
    );
    vm.eval(r#"
        const editor = document.querySelector("div");
        const p = editor.firstChild;
        const sel = getSelection();
        editor.focus();
        let cancel, reported;
        function prepare(mode, html, forward, offset) {
            editor.style.whiteSpace = mode;
            p.innerHTML = html;
            const node = forward ? p.firstChild : p.lastChild;
            sel.collapse(node, forward ? node.length : offset);
            cancel = true;
            reported = "";
        }
        editor.onbeforeinput = event => {
            const [r] = event.getTargetRanges();
            if (r.startContainer === p && (r.endContainer === p || r.endContainer === p.lastChild)) {
                reported = r.startOffset + "/" + (r.endContainer === p ? "p" : "text") + "/" + r.endOffset;
            }
            if (cancel) event.preventDefault();
        };
    "#).unwrap();
    for (key, mode, html, offset, range, after) in [
        ("Delete", "normal", "abc <br>def", 0, "1/p/2", "abc def"),
        ("Backspace", "normal", "abc <br>def", 0, "1/p/2", "abc def"),
        ("Delete", "normal", "abc<br> def", 0, "1/text/1", "abcdef"),
        (
            "Backspace",
            "normal",
            "abc<br> def",
            0,
            "1/text/1",
            "abcdef",
        ),
        (
            "Backspace",
            "normal",
            "abc<br> def",
            1,
            "1/text/1",
            "abcdef",
        ),
        (
            "Delete",
            "normal",
            "abc <br>  def",
            0,
            "1/text/2",
            "abc def",
        ),
        (
            "Backspace",
            "pre-wrap",
            "abc <br> def",
            0,
            "1/p/2",
            "abc  def",
        ),
    ] {
        let case = format!("{key} {mode} {html} at {offset}");
        vm.eval(&format!(
            r#"prepare("{mode}", "{html}", {}, {offset})"#,
            key == "Delete"
        ))
        .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("reported").unwrap(), range, "{case}");
        assert_eq!(vm.eval("p.innerHTML").unwrap(), html, "{case}");
        vm.eval("cancel = false; reported = ''").unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("reported").unwrap(), range, "{case}");
        assert_eq!(vm.eval("p.innerHTML").unwrap(), after, "{case}");
    }
}

#[cfg(feature = "devtools")]
#[test]
fn deletion_target_ranges_include_inline_wrappers_emptied_by_the_key() {
    let mut vm = new_parsed_test_vm(
        "https://delete-inline-range.test/",
        "<!doctype html><div contenteditable><p></p></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        const p = editor.firstChild;
        const sel = getSelection();
        editor.focus();
        let cancel, reported, text;
        function prepare(html, forward, inside) {
            p.innerHTML = html;
            text = p.querySelector("span");
            while (text.firstChild) text = text.firstChild;
            const node = inside ? text : forward ? p.firstChild : p.lastChild;
            sel.collapse(node, forward === inside ? 0 : node.length);
            cancel = true;
            reported = "";
        }
        editor.onbeforeinput = event => {
            const [r] = event.getTargetRanges();
            const point = (node, offset) =>
                (node === text ? "text" : node === p.firstChild ? "left" :
                 node === p.lastChild ? "right" : node.localName) + offset;
            reported = point(r.startContainer, r.startOffset) + "-" +
                       point(r.endContainer, r.endOffset);
            if (cancel) event.preventDefault();
        };
    "#,
    )
    .unwrap();
    let single = "a<span>b</span>c";
    for (key, inside, html, range, after) in [
        ("Delete", false, single, "left1-p2", "ac"),
        ("Delete", true, single, "p1-p2", "ac"),
        ("Backspace", false, single, "p1-right0", "ac"),
        ("Backspace", true, single, "p1-p2", "ac"),
        ("Delete", true, "a<span><b>b</b></span>c", "p1-p2", "ac"),
        (
            "Delete",
            true,
            "a<span><b>b</b>x</span>c",
            "span0-span1",
            "a<span>x</span>c",
        ),
        (
            "Delete",
            true,
            "a<span>bc</span>d",
            "text0-text1",
            "a<span>c</span>d",
        ),
    ] {
        let case = format!("{key} {html} inside={inside}");
        vm.eval(&format!(
            r#"prepare("{html}", {}, {inside})"#,
            key == "Delete"
        ))
        .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("reported").unwrap(), range, "{case}");
        assert_eq!(vm.eval("p.innerHTML").unwrap(), html, "{case}");
        vm.eval("cancel = false; reported = ''").unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("reported").unwrap(), range, "{case}");
        assert_eq!(vm.eval("p.innerHTML").unwrap(), after, "{case}");
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_reports_padding_and_trimmed_spaces_around_horizontal_rules() {
    let mut vm = new_parsed_test_vm(
        "https://delete-horizontal-rule.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(r#"
        const editor = document.querySelector("div");
        editor.focus();
        const sel = getSelection();
        let line, cancel, events, anchor, offset;
        editor.onbeforeinput = event => {
          const [r] = event.getTargetRanges();
          function point(node, offset) {
            if (node === line) return String(offset);
            if (node === line.firstChild) return "left:" + offset;
            if (node === line.lastChild) return "right:" + offset;
            throw Error("unexpected boundary");
          }
          events.push(point(r.startContainer, r.startOffset) + "-" + point(r.endContainer, r.endOffset));
          if (cancel) event.preventDefault();
        };
        editor.oninput = () => events.push("input");
        function prepare(content, forward) {
          editor.innerHTML = "<div>" + content + "</div>";
          line = editor.firstChild;
          if (!forward) {
            sel.collapse(line.lastChild, line.lastChild.data.search(/\S/));
          } else if (line.firstChild.nodeType === 3) {
            sel.collapse(line.firstChild, line.firstChild.data.trimEnd().length);
          } else {
            sel.collapse(line, 1);
          }
          anchor = sel.anchorNode;
          offset = sel.anchorOffset;
          events = [];
          cancel = true;
        }
    "#).unwrap();
    for (key, initial, bounds, expected) in [
        ("Backspace", "abc <hr>def", "left:3-2", "abcdef"),
        ("Backspace", "abc<hr> def", "1-right:1", "abcdef"),
        ("Backspace", "a😀  <hr>  def", "left:3-right:2", "a😀def"),
        ("Backspace", "abc&nbsp;<hr>def", "1-2", "abc&nbsp;def"),
        ("Delete", "abc <hr>def", "1-2", "abcdef"),
        ("Delete", "abc<hr> def", "1-2", "abcdef"),
        ("Delete", "abc<br><hr>def", "1-3", "abcdef"),
        ("Backspace", "abc<br><hr>def", "1-3", "abcdef"),
        ("Delete", "<img><br><hr>def", "1-3", "<img>def"),
        ("Backspace", "abc<br><br><hr>def", "3-4", "abc<br><br>def"),
        (
            "Delete",
            "abc<br><hr style='display:inline'>def",
            "1-2",
            r#"abc<hr style="display:inline">def"#,
        ),
    ] {
        vm.eval(&format!(r#"prepare("{initial}", {})"#, key == "Delete"))
            .unwrap();
        let before = vm.eval("line.innerHTML").unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("events.join()").unwrap(), bounds, "{key} {initial}");
        assert_eq!(vm.eval("line.innerHTML").unwrap(), before);
        assert_eq!(
            vm.eval("sel.isCollapsed && sel.anchorNode === anchor && sel.anchorOffset === offset")
                .unwrap(),
            "true"
        );
        vm.eval("cancel = false; events.length = 0").unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("events.join()").unwrap(), format!("{bounds},input"));
        assert_eq!(
            vm.eval("line.innerHTML").unwrap(),
            expected,
            "{key} {initial}"
        );
    }
    vm.eval(r#"prepare("abc<br><hr>def", false); document.execCommand("delete")"#)
        .unwrap();
    assert_eq!(vm.eval("line.innerHTML").unwrap(), "abc<br>def");
    vm.eval(r#"prepare("abc<br><hr>def", true); document.execCommand("forwardDelete")"#)
        .unwrap();
    assert_eq!(vm.eval("line.innerHTML").unwrap(), "abcdef");
}

#[cfg(feature = "devtools")]
#[test]
fn beforeinput_includes_the_trailing_break_removed_between_paragraphs() {
    let mut vm = new_parsed_test_vm(
        "https://join-trailing-break.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        host.focus();
        const sel = getSelection();
        let reported, left, right, text;
        function prepare(content, forward) {
          host.innerHTML = "<p>" + content + "</p><p>def</p>";
          left = host.firstChild;
          right = host.lastChild.firstChild;
          text = left.firstChild;
          if (!forward) sel.collapse(right, 0);
          else if (content === "abc<br>") sel.collapse(text, 3);
          else sel.collapse(left, left.childNodes.length - 1);
          reported = "";
          host.onbeforeinput = event => {
            const [r] = event.getTargetRanges();
            reported = [r.startContainer === left ? "p" : r.startContainer === text ? "text" : "?",
              r.startOffset, r.endContainer === right, r.endOffset].join("/");
            event.preventDefault();
          };
        }
    "#,
    )
    .unwrap();
    for (key, html, expected) in [
        ("Delete", "abc<br>", "text/3/true/0"),
        ("Backspace", "abc<br>", "p/1/true/0"),
        ("Delete", "abc<br><br>", "p/2/true/0"),
        ("Backspace", "abc<br><br>", "p/2/true/0"),
        ("Delete", "<img><br>", "p/1/true/0"),
        ("Delete", "<br>", "p/0/true/0"),
    ] {
        vm.eval(&format!("prepare('{html}', {})", key == "Delete"))
            .unwrap();
        let before = vm
            .eval("[host.innerHTML,sel.focusNode.nodeName,sel.focusOffset].join('|')")
            .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("reported").unwrap(), expected, "{key} at {html}");
        assert_eq!(
            vm.eval("[host.innerHTML,sel.focusNode.nodeName,sel.focusOffset].join('|')")
                .unwrap(),
            before
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn beforeinput_starts_at_the_break_removed_when_delete_joins_nested_lines() {
    let mut vm = new_parsed_test_vm(
        "https://nested-line-join.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        host.focus();
        const sel = getSelection();
        let text, incoming, reported;
        function prepare(html) {
          host.innerHTML = html;
          const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
          text = walker.nextNode();
          incoming = walker.nextNode();
          sel.collapse(text, text.length);
          reported = "";
        }
        host.onbeforeinput = event => {
          const [range] = event.getTargetRanges();
          const br = host.querySelector("br");
          reported = [range.startContainer === (br ? br.parentNode : text),
            range.startOffset, range.endContainer === incoming, range.endOffset].join("/");
          event.preventDefault();
        };
        "#,
    )
    .unwrap();
    for (html, expected) in [
        ("<div>abc<br><p>def<br>ghi</p></div>", "true/1/true/0"),
        ("<div><p>abc<br></p>def</div>", "true/1/true/0"),
        ("<div>abc<p>def</p></div>", "true/3/true/0"),
        ("<div><p>abc</p>def</div>", "true/3/true/0"),
    ] {
        vm.eval(&format!("prepare('{html}')")).unwrap();
        vm.dispatch_key_event("keydown", "Delete", "Delete", "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("reported").unwrap(), expected, "{html}");
        assert_eq!(vm.eval("host.innerHTML").unwrap(), html);
        assert_eq!(
            vm.eval("sel.isCollapsed && sel.focusNode === text && sel.focusOffset === 3")
                .unwrap(),
            "true"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn beforeinput_reports_padding_and_spaces_when_joining_an_empty_paragraph() {
    let mut vm = new_parsed_test_vm(
        "https://join-blank-line.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(r#"
        const host = document.querySelector("div");
        host.focus();
        const sel = getSelection();
        let reported;
        function prepare(html, forward) {
          host.innerHTML = html;
          const left = host.firstChild;
          const right = host.lastChild;
          sel.collapse(forward ? left : right, 0);
          reported = "";
          host.onbeforeinput = event => {
            const [r] = event.getTargetRanges();
            const name = node => node === left ? "left" : node === right ? "right" :
              node === left.firstChild ? "prefix" : node === right.firstChild ? "suffix" : "?";
            reported = [name(r.startContainer), r.startOffset, name(r.endContainer), r.endOffset].join("/");
            event.preventDefault();
          };
        }
    "#).unwrap();
    for (key, html, expected) in [
        ("Backspace", "<p>abc</p><p><br></p>", "prefix/3/right/1"),
        ("Backspace", "<p>abc  </p><p><br></p>", "prefix/3/right/1"),
        (
            "Backspace",
            "<p>abc</p><p><span><br></span></p>",
            "prefix/3/right/1",
        ),
        (
            "Backspace",
            "<p>abc</p><p><span></span><br></p>",
            "prefix/3/right/2",
        ),
        ("Backspace", "<p>abc</p><p><br><br></p>", "prefix/3/right/0"),
        (
            "Backspace",
            "<p>abc<span contenteditable=\"false\">def</span></p><p><br></p>",
            "left/2/right/1",
        ),
        ("Delete", "<p><br></p><p>  def</p>", "left/0/suffix/2"),
        (
            "Delete",
            "<p><br></p><p style=\"white-space: pre\">  def</p>",
            "left/0/suffix/0",
        ),
    ] {
        vm.eval(&format!("prepare('{html}', {})", key == "Delete"))
            .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("reported").unwrap(), expected, "{key} at {html}");
        assert_eq!(vm.eval("host.innerHTML").unwrap(), html);
        let paragraph = if key == "Delete" {
            "firstChild"
        } else {
            "lastChild"
        };
        assert_eq!(
            vm.eval(&format!(
                "sel.isCollapsed && sel.focusOffset === 0 && sel.focusNode === host.{paragraph}"
            ))
            .unwrap(),
            "true"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_delete_discards_empty_formatting_before_paragraph_padding() {
    let mut vm = new_parsed_test_vm(
        "https://join-blank-formatting.test/",
        "<!doctype html><style>em { display: inline-block; width: 10px }</style><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        host.focus();
        const sel = getSelection();
        let reported;
        function prepare(markup, forward, cancel) {
          const blank = "<p>" + markup + "<br></p>";
          const content = "<p>abc</p>";
          host.innerHTML = forward ? blank + content : content + blank;
          const p = forward ? host.firstChild : host.lastChild;
          sel.collapse(p.firstChild, 0);
          reported = "";
          host.onbeforeinput = event => {
            const [r] = event.getTargetRanges();
            reported = forward ? r.startContainer === p && r.startOffset :
                                 r.endContainer === p && r.endOffset;
            if (cancel) event.preventDefault();
          };
        }
    "#,
    )
    .unwrap();
    for (key, expected) in [("Delete", "0"), ("Backspace", "2")] {
        for cancel in [true, false] {
            vm.eval(&format!(
                "prepare('<span></span>', {}, {cancel})",
                key == "Delete"
            ))
            .unwrap();
            let original = vm.eval("host.innerHTML").unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(vm.eval("reported").unwrap(), expected, "{key}");
            assert_eq!(
                vm.eval("host.innerHTML").unwrap(),
                if cancel {
                    original.as_str()
                } else {
                    "<p>abc</p>"
                },
                "{key}"
            );
            assert_eq!(
                vm.eval("sel.isCollapsed && host.contains(sel.focusNode)")
                    .unwrap(),
                "true"
            );
        }
    }
    for (gap, keep) in [
        ("<b><i></i></b><span></span>", false),
        ("<span id=\"kept\"></span>", true),
        ("<span><!--keep--></span>", true),
        ("<em></em>", true),
        ("<span>x</span>", true),
    ] {
        vm.eval(&format!(
            "prepare('{gap}',false,false);globalThis.beforeNode=host.lastChild.firstChild;"
        ))
        .unwrap();
        vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("host.contains(beforeNode)").unwrap(),
            keep.to_string(),
            "{gap}"
        );
        if !keep {
            assert_eq!(vm.eval("host.innerHTML").unwrap(), "<p>abc</p>");
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn beforeinput_reports_the_placeholder_removed_by_a_paragraph_join() {
    let mut vm = new_parsed_test_vm(
        "https://join-empty-paragraph.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        const sel = getSelection();
        let reported;
        function prepare(html) {
          editor.innerHTML = "<p>abc</p><p>" + html + "</p>";
          const prefix = editor.firstChild.firstChild;
          const paragraph = editor.lastChild;
          sel.setBaseAndExtent(paragraph, 0, prefix, 3);
          reported = "";
          editor.onbeforeinput = event => {
            const [r] = event.getTargetRanges();
            reported = [r.startContainer === prefix, r.startOffset,
                        r.endContainer === paragraph, r.endOffset].join("/");
            event.preventDefault();
          };
        }
    "#,
    )
    .unwrap();
    for (key, html, expected) in [
        ("Backspace", "<br>", 1),
        ("Delete", "<br>", 1),
        ("Delete", "<span><br></span>", 1),
        ("Delete", "<br><br>", 0),
        ("Backspace", "<br>def", 0),
        ("x", "<br>", 0),
    ] {
        vm.eval(&format!("prepare('{html}')")).unwrap();
        let (code, text) = if key == "x" { ("KeyX", "x") } else { (key, "") };
        vm.dispatch_key_event("keydown", key, code, text, 0, false, !text.is_empty())
            .unwrap();
        assert_eq!(
            vm.eval("reported").unwrap(),
            format!("true/3/true/{expected}"),
            "{key} at {html}"
        );
        assert_eq!(
            vm.eval("sel.anchorNode === editor.lastChild && sel.anchorOffset === 0 && sel.focusOffset === 3 && editor.innerHTML").unwrap(),
            format!("<p>abc</p><p>{html}</p>")
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn beforeinput_ranges_describe_the_edit_before_listeners_change_selection() {
    let mut vm = new_parsed_test_vm(
        "https://beforeinput-ranges.test/",
        "<!doctype html><div contenteditable><p>abcd</p></div><input value=abc>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        const p = editor.firstChild;
        const text = p.firstChild;
        const selection = getSelection();
        editor.focus();
        selection.collapse(text, 2);
        const events = [];
        const record = e => {
          const ranges = e.getTargetRanges();
          const r = ranges[0];
          events.push([e.type, ranges.length, r ? [
            r instanceof StaticRange && r.startContainer === text && r.endContainer === text,
            r.startOffset, r.endOffset
          ].join(":") : ""].join("/"));
        };
        document.addEventListener("beforeinput", e => {
          globalThis.savedEvent = e;
          if (e.inputType === "deleteContentBackward") selection.collapse(text, 3);
          record(e);
          if (e.inputType === "insertText") e.preventDefault();
        });
        document.addEventListener("input", record);
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("[text.data, ...events, savedEvent.getTargetRanges().length].join('|')")
            .unwrap(),
        "abd|beforeinput/1/true:1:2|input/0/|0"
    );
    vm.eval("events.length = 0; selection.setBaseAndExtent(p, 1, p, 0);")
        .unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("[p.textContent, ...events, savedEvent.getTargetRanges().length].join('|')")
            .unwrap(),
        "abd|beforeinput/1/true:0:3|0"
    );
    vm.eval("events.length = 0; selection.collapse(p, 1);")
        .unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("[...events, p.innerHTML].join('|')").unwrap(),
        "beforeinput/1/true:3:3|abd"
    );
    vm.eval("events.length = 0; text.data = 'x😀y'; selection.collapse(text, 1);")
        .unwrap();
    vm.dispatch_key_event("keydown", "Delete", "Delete", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("[text.data, ...events].join('|')").unwrap(),
        "xy|beforeinput/1/true:1:3|input/0/"
    );
    vm.eval(
        "events.length = 0; selection.selectAllChildren(p); editor.addEventListener('beforeinput', e => e.preventDefault(), { once: true });",
    )
    .unwrap();
    let accelerator = if cfg!(target_os = "macos") { 4 } else { 2 };
    vm.dispatch_key_event("keydown", "b", "KeyB", "", accelerator, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("[savedEvent.inputType, ...events, p.innerHTML].join('|')")
            .unwrap(),
        "formatBold|beforeinput/1/true:0:2|xy"
    );
    vm.eval("events.length = 0; document.querySelector('input').focus();")
        .unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(vm.eval("events.join('|')").unwrap(), "beforeinput/0/");
}

#[test]
fn input_event_ranges_follow_the_original_target_during_shadow_dispatch() {
    let mut vm = new_storage_html_test_vm("https://input-ranges-shadow.test/");
    vm.eval(
        r#"
        const host = document.createElement('div');
        document.body.appendChild(host);
        const root = host.attachShadow({mode:'open'});
        const text = root.appendChild(document.createTextNode('test'));
        const range = new StaticRange({
          startContainer: text, startOffset: 1, endContainer: text, endOffset: 2
        });
        const event = new InputEvent('input', {composed:true, bubbles:true, targetRanges:[range]});
        const counts = [];
        const record = e => counts.push(e.getTargetRanges().length);
        document.addEventListener('input', record, true);
        root.addEventListener('input', record);
        host.addEventListener('input', record);
        text.dispatchEvent(event);
        record(event);
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("counts.join(',')").unwrap(), "0,1,0,0");
}

#[test]
fn exec_command_delete_unwraps_only_redundant_outer_divs() {
    let mut vm = new_parsed_test_vm(
        "https://join-outer-div.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  editor.focus();
  for (const [markup, expected] of [
    ["<div>ab<div>cd</div></div>", "abcd"],
    ["<div><div>ab</div>cd</div>", "<div>abcd</div>"],
    ["<div><p>ab</p>cd</div>", "<p>abcd</p>"],
    ["<div><b>ab</b><div><i>cd</i></div></div>", "<b>ab</b><i>cd</i>"],
    ["<div id=x>ab<div>cd</div></div>", '<div id="x">abcd</div>'],
    ["<div class=x><div>ab</div>cd</div>", '<div class="x"><div>abcd</div></div>'],
    ["<section>ab<div>cd</div></section>", "<section>abcd</section>"],
    ["<div>ab<div>cd</div></div><p>z</p>", "<div>abcd</div><p>z</p>"],
    ["z<div><div>ab</div>cd</div>", "z<div><div>abcd</div></div>"],
    ["<div>ab<div>cd<br>next</div></div>", "<div>abcd<div>next</div></div>"],
  ]) {
    for (const command of ["delete", "forwardDelete", "range"]) {
      editor.innerHTML = markup;
      const original = editor.innerHTML;
      const outer = editor.firstElementChild;
      const walker = document.createTreeWalker(outer, NodeFilter.SHOW_TEXT);
      const left = walker.nextNode(), right = walker.nextNode();
      const live = new Range();
      live.setStart(left, 1);
      live.setEnd(left, 2);
      selection.collapse(left, 2);
      if (command === "delete") selection.collapse(right, 0);
      if (command === "range") selection.extend(right, 0);
      const ok = document.execCommand(command === "range" ? "delete" : command);
      if (!ok || editor.innerHTML !== expected || !left.isConnected || !right.isConnected ||
          !selection.isCollapsed || selection.anchorNode !== left || selection.anchorOffset !== 2 ||
          live.startContainer !== left || live.toString() !== "b") {
        failures.push([markup, command, editor.innerHTML, selection.anchorOffset, live.toString()]);
      }
      if (!document.execCommand("undo") || editor.innerHTML !== original ||
          !document.execCommand("redo") || editor.innerHTML !== expected) {
        failures.push(["history", markup, command, editor.innerHTML]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("joining nested paragraphs should preserve significant wrappers and ranges");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_joins_nested_editable_blocks() {
    let mut vm = new_storage_html_test_vm("https://exec-command-delete-nested-blocks.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  document.body.append(host);
  host.focus();
  const selection = getSelection();
  const atJoin = text => selection.isCollapsed &&
    selection.anchorNode === text && selection.anchorOffset === 3;

  host.innerHTML = "foo<br><ol><li><b>bar</b></li><li>baz</li></ol>";
  const prefix = host.firstChild;
  const moved = host.querySelector("b");
  selection.collapse(prefix, 3);
  const forward = document.execCommand("forwardDelete") && atJoin(prefix) &&
    host.querySelector("b") === moved;
  const list = host.innerHTML;

  const ranges = ["delete", "forwardDelete"].map(command => {
    host.innerHTML = "<p>fooBAR</p><blockquote><p>BAZqux</p><p>tail</p></blockquote>";
    const [left, right] = [...host.querySelectorAll("p")].map(p => p.firstChild);
    selection.setBaseAndExtent(left, 3, right, 3);
    const joined = document.execCommand(command) && atJoin(left);
    return [joined, host.innerHTML];
  });
  return JSON.stringify([forward, list, ...ranges]);
})()
"#,
        )
        .expect("deletion should join the adjacent editable blocks");
    assert_eq!(
        result,
        r#"[true,"foo<b>bar</b><ol><li>baz</li></ol>",[true,"<p>fooqux</p><blockquote><p>tail</p></blockquote>"],[true,"<p>fooqux</p><blockquote><p>tail</p></blockquote>"]]"#
    );
}

#[test]
fn exec_command_delete_joins_text_items_inside_contents_wrappers() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-delete-text-item.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  host.focus();
  const selection = getSelection();
  const failures = [];
  for (const display of ["flex", "grid", "inline-flex", "inline-grid"]) {
    for (const command of ["delete", "forwardDelete"]) {
      for (const side of [0, 1]) {
        host.innerHTML = '<div><span>abc</span><span>def</span><span>tail</span></div>';
        const row = host.firstChild;
        row.style.display = display;
        row.children[side].style.display = "contents";
        const [left, right, tail] = row.children;
        const prefix = left.firstChild, suffix = right.firstChild;
        const before = host.innerHTML;
        if (command === "delete") selection.collapse(suffix, 0);
        else selection.collapse(prefix, 3);
        const changed = document.execCommand(command);
        const after = host.innerHTML;
        if (!changed || row.parentNode !== host || row.firstChild !== left ||
            left.nextSibling !== tail || right.parentNode || left.lastChild !== suffix ||
            left.textContent !== "abcdef" || !selection.isCollapsed ||
            selection.anchorNode !== prefix || selection.anchorOffset !== 3 ||
            !document.execCommand("undo") || host.innerHTML !== before ||
            !document.execCommand("redo") || host.innerHTML !== after) {
          failures.push([display, command, side, after, host.innerHTML]);
        }
      }
    }
  }
  host.innerHTML = '<div><span>abc</span><span style="display:contents">def</span></div>';
  const row = host.firstChild, inline = row.lastChild;
  selection.collapse(row.firstChild.firstChild, 3);
  if (!document.execCommand("forwardDelete") || inline.parentNode !== row ||
      inline.textContent !== "ef") failures.push(["inline", host.innerHTML]);
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("join the text of adjacent editable items");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_forward_delete_keeps_the_line_after_an_empty_item_container() {
    let mut vm = new_parsed_test_vm(
        "https://delete-empty-item.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div"), sel = getSelection(), failures = [];
  box.focus();
  for (const display of ["flex", "inline-flex", "grid", "inline-grid"]) {
    for (const tail of ["<div>abc</div>", "<p><b>abc</b></p>", "abc"]) {
      box.innerHTML = '<div style="display:' + display + '"><span><br></span></div>' + tail;
      const before = box.innerHTML, empty = box.firstChild, next = box.lastChild;
      const text = box.querySelector("b")?.firstChild || next.firstChild || next;
      const live = document.createRange();
      live.setStart(text, 1);
      live.setEnd(text, 3);
      sel.collapse(empty.firstChild, 0);
      if (!document.execCommand("forwardDelete") || box.innerHTML !== tail ||
          box.firstChild !== next || empty.isConnected || live.startContainer !== text ||
          live.toString() !== "bc" || !sel.isCollapsed || sel.anchorNode !== text ||
          sel.anchorOffset !== 0 || !document.execCommand("undo") || box.innerHTML !== before ||
          !document.execCommand("redo") || box.innerHTML !== tail ||
          !document.execCommand("insertText", false, "X") ||
          box.innerHTML !== tail.replace("abc", "Xabc"))
        failures.push([display, tail, box.innerHTML, sel.anchorNode.nodeName, sel.anchorOffset]);
    }
  }
  for (const [prefix, text] of [["<span>one</span>", ""], ["", "two"]]) {
    box.innerHTML = '<div style="display:flex">' + prefix + '<span>' + text +
      '<br></span></div><div>abc</div>';
    const row = box.firstChild, item = row.lastChild;
    sel.collapse(item, text ? 1 : 0);
    if (!document.execCommand("forwardDelete") || box.firstChild !== row ||
        item.parentNode !== row || row.innerHTML !== prefix + "<span>" + text + "abc</span>")
      failures.push([prefix, text, box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("keep the paragraph following an empty item container");
    assert_eq!(result, "[]");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_forward_delete_can_cancel_removal_of_an_empty_item_container() {
    let mut vm = new_parsed_test_vm(
        "https://delete-empty-item.test/",
        "<!doctype html><div contenteditable><div style='display:flex'><span><br></span></div><p>abc</p></div>",
    );
    vm.eval(r#"
        const box = document.querySelector("div"), sel = getSelection();
        const item = box.querySelector("span"), paragraph = box.lastChild, text = paragraph.firstChild;
        const original = box.innerHTML, events = [];
        box.focus();
        sel.collapse(item, 0);
        box.onbeforeinput = event => {
          const [range] = event.getTargetRanges();
          events.push(range.startContainer === item && range.startOffset === 0 &&
                      paragraph.contains(range.endContainer) && range.endOffset === 0);
          if (events.length === 1) event.preventDefault();
        };
        box.oninput = event => events.push(event.inputType);
    "#).unwrap();
    vm.dispatch_key_event("keydown", "Delete", "Delete", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("box.innerHTML === original && sel.anchorNode === item")
            .unwrap(),
        "true"
    );
    vm.dispatch_key_event("keydown", "Delete", "Delete", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
        box.firstChild === paragraph && box.innerHTML === "<p>abc</p>" &&
        sel.isCollapsed && sel.anchorNode === text && sel.anchorOffset === 0 &&
        events.join() === "true,true,deleteContentForward"
    "#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn exec_command_delete_joins_a_list_item_to_a_trailing_empty_line() {
    let mut vm = new_parsed_test_vm(
        "https://list-empty-line.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  box.focus();
  const sel = getSelection(), failures = [];
  for (const forward of [false, true]) {
    for (const tail of ["<br>", "<p><br></p>", "<div><br></div>"]) {
      for (const [before, after, typed] of [
        ["abc", "abc", "abc!"],
        ["abc<br>", "abc", "abc!"],
        ["<b>abc<br></b>", "<b>abc</b>", "<b>abc!</b>"],
        ["<br>", "<br>", "!"],
        ["abc<br><br>", "abc<br><br>", "abc<br>!"]
      ]) {
        const tag = forward ? "ul" : "ol";
        const list = text => "<" + tag + "><li>one</li><li>" + text + "</li></" + tag + ">";
        box.innerHTML = list(before) + tail;
        const item = box.firstChild.lastChild;
        const end = item.querySelector("b") || item;
        if (forward) {
          if (end.lastChild.localName === "br") sel.collapse(end, end.childNodes.length - 1);
          else sel.collapse(end.lastChild, 3);
        } else if (tail === "<br>") sel.collapse(box, 1);
        else sel.collapse(box.lastChild, 0);
        const ok = document.execCommand(forward ? "forwardDelete" : "delete");
        const joined = box.innerHTML;
        const inside = sel.isCollapsed && item.contains(sel.anchorNode);
        const inserted = document.execCommand("insertText", false, "!");
        if (!ok || !inside || joined !== list(after) || !inserted || box.innerHTML !== list(typed))
          failures.push([forward, before, tail, joined, inside, box.innerHTML]);
      }
    }
  }
  for (const forward of [false, true]) {
    box.innerHTML = "<ul><li>abc<br></li></ul><br><ul><li>def</li></ul>";
    const text = box.querySelector("li").firstChild;
    sel.collapse(forward ? text : box, forward ? 3 : 1);
    const expected = forward ? "<ul><li>abc</li></ul><ul><li>def</li></ul>" :
                               "<ul><li>abc</li><li>def</li></ul>";
    if (!document.execCommand(forward ? "forwardDelete" : "delete") ||
        box.innerHTML !== expected || sel.anchorNode !== text || sel.anchorOffset !== 3)
      failures.push([forward, "between lists", box.innerHTML]);
    box.innerHTML = "<ol><li>abc<br></li></ol><br>def";
    sel.collapse(forward ? box.querySelector("li").firstChild : box, forward ? 3 : 1);
    if (!document.execCommand(forward ? "forwardDelete" : "delete") ||
        box.innerHTML !== "<ol><li>abc</li></ol>def")
      failures.push([forward, "following text", box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("deleting an empty line after a list should keep typing in the last item");
    assert_eq!(result, "[]");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_joins_the_blank_line_after_a_list() {
    for (key, select) in [
        ("Backspace", "sel.collapse(box, 1)"),
        ("Delete", "sel.collapse(text, 3)"),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://list-empty-line.test/",
            "<!doctype html><div contenteditable><ul><li>abc<br></li></ul><br></div>",
        );
        vm.eval(
            r#"
            const box = document.querySelector("div");
            box.focus();
            const text = box.querySelector("li").firstChild, sel = getSelection();
            const ranges = [];
            box.onbeforeinput = e => {
              const [range] = e.getTargetRanges();
              ranges.push(range.startContainer === text && range.startOffset === 3 &&
                          range.endContainer === box && range.endOffset === 2);
              if (ranges.length === 1) e.preventDefault();
            };
            "#,
        )
        .unwrap();
        vm.eval(select).unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("box.innerHTML").unwrap(),
            "<ul><li>abc<br></li></ul><br>"
        );
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("[ranges.join(), sel.anchorNode === text, sel.anchorOffset, box.innerHTML].join('|')").unwrap(),
            "true,true|true|3|<ul><li>abc</li></ul>",
            "{key}"
        );
    }
}

#[test]
fn exec_command_delete_clears_the_only_empty_div_line() {
    let mut vm = new_parsed_test_vm(
        "https://delete-empty-div.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const command of ["delete", "forwardDelete"]) {
    for (const nested of [false, true]) {
      box.innerHTML = nested
        ? '<div contenteditable="false"><div contenteditable><div><br></div></div></div>'
        : '<div><div><br></div></div>';
      const host = nested ? box.querySelector('[contenteditable=""]') : box;
      const before = box.innerHTML;
      const line = host.querySelector("br").parentNode;
      host.focus();
      selection.collapse(line, 0);
      if (!document.execCommand(command) || host.innerHTML !== "<br>" ||
          !selection.isCollapsed || selection.anchorNode !== host || selection.anchorOffset !== 0 ||
          (nested && !box.contains(host))) {
        failures.push([command, nested, "delete", box.innerHTML, selection.anchorNode?.nodeName, selection.anchorOffset]);
        continue;
      }
      if (!document.execCommand("undo") || box.innerHTML !== before ||
          selection.anchorNode !== host.querySelector("br").parentNode || selection.anchorOffset !== 0) {
        failures.push([command, nested, "undo", box.innerHTML, selection.anchorNode?.nodeName, selection.anchorOffset]);
        continue;
      }
      if (!document.execCommand("redo") || host.innerHTML !== "<br>" ||
          selection.anchorNode !== host || selection.anchorOffset !== 0 ||
          !document.execCommand("insertText", false, "x") || host.innerHTML !== "x")
        failures.push([command, nested, "redo", box.innerHTML, selection.anchorNode?.nodeName, selection.anchorOffset]);
    }
    for (const html of ['<div id="keep"><div><br></div></div>', '<p><br></p>',
                        '<div><br id="keep"></div>', '<div><br contenteditable="false"></div>',
                        '<div><div><br></div><!--keep--></div>', '<br>']) {
      box.innerHTML = html;
      box.focus();
      selection.collapse(box.querySelector("br").parentNode, 0);
      document.execCommand(command);
      if (box.innerHTML !== html) failures.push([command, "retained", html, box.innerHTML]);
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("deleting an empty line should preserve the editing host and history");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_joins_paragraphs_across_empty_blocks() {
    let mut vm = new_parsed_test_vm(
        "https://join-empty-blocks.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  box.focus();
  const sel = getSelection(), failures = [];
  for (const forward of [false, true]) {
    const command = forward ? "forwardDelete" : "delete";
    for (const nested of [false, true]) {
      const left = text => nested ? "<div><div><p>" + text + "</p></div></div>" : "<div>" + text + "</div>";
      const right = nested ? "<div><div>bar</div></div>" : "<div>bar</div>";
      for (const gap of ["<div></div>", "<div></div><p></p>", "<div>  <!--empty--></div>"]) {
        const original = left("foo") + gap + right;
        box.innerHTML = original;
        const text = nested ? box.querySelector("p").firstChild : box.firstChild.firstChild;
        const suffix = nested ? box.lastChild.firstChild.firstChild : box.lastChild.firstChild;
        sel.collapse(forward ? text : suffix, forward ? 3 : 0);
        const ok = document.execCommand(command);
        const joined = box.innerHTML;
        const caret = sel.isCollapsed && sel.anchorNode === text && sel.anchorOffset === 3;
        if (!ok || !caret || joined !== left("foobar") ||
            !document.execCommand("undo") || box.innerHTML !== original ||
            !document.execCommand("redo") || box.innerHTML !== joined ||
            !document.execCommand("insertText", false, "!") || box.innerHTML !== left("foo!bar"))
          failures.push([command, nested, gap, joined, caret, box.innerHTML]);
      }
    }
    box.innerHTML = "<div>foo</div><div><br></div><div>bar</div>";
    sel.collapse(forward ? box.firstChild.firstChild : box.lastChild.firstChild, forward ? 3 : 0);
    if (!document.execCommand(command) || box.innerHTML !== "<div>foo</div><div>bar</div>")
      failures.push([command, "blank line", box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("deletion should join the text on either side of empty paragraphs");
    assert_eq!(result, "[]");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_spans_empty_blocks_between_paragraphs() {
    for (key, select) in [
        ("Backspace", "sel.collapse(right, 0)"),
        ("Delete", "sel.collapse(left, 3)"),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://join-empty-blocks.test/",
            "<!doctype html><div contenteditable><div>foo</div><div></div><div>bar</div></div>",
        );
        vm.eval(
            r#"
            const box = document.querySelector("div");
            box.focus();
            const left = box.firstChild.firstChild, right = box.lastChild.firstChild;
            const sel = getSelection();
            let spansGap = false;
            box.onbeforeinput = e => {
              const [range] = e.getTargetRanges();
              spansGap = range.startContainer === left && range.startOffset === 3 &&
                         range.endContainer === right && range.endOffset === 0;
            };
            "#,
        )
        .unwrap();
        vm.eval(select).unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval(
                "[spansGap, sel.anchorNode === left, sel.anchorOffset, box.innerHTML].join('|')"
            )
            .unwrap(),
            "true|true|3|<div>foobar</div>",
            "{key}"
        );
    }
}

#[test]
fn exec_command_delete_consumes_the_separator_when_joining_an_empty_paragraph() {
    let mut vm = new_parsed_test_vm(
        "https://join-empty-paragraph.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
        const editor = document.querySelector("div");
        editor.focus();
        const selection = getSelection();
        function join(left, between) {
          editor.innerHTML = "<p>" + left + "</p>" + between + "<p><br></p>";
          selection.collapse(editor.lastChild, 0);
          document.execCommand("delete");
          const joined = editor.innerHTML;
          document.execCommand("insertText", false, "d");
          return [joined, editor.innerHTML];
        }
        JSON.stringify([join("abc<br> ", " "), join("abc<br> ", ""),
                        join("<br>", ""), join("abc<br><br>", "")])
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            r#"[["<p>abc</p>","<p>abcd</p>"],["<p>abc</p>","<p>abcd</p>"],"#,
            r#"["<p><br></p>","<p>d</p>"],["<p>abc<br><br></p>","<p>abc<br>d</p>"]]"#,
        )
    );
}

#[test]
fn exec_command_forward_delete_joins_across_a_wrapped_or_whitespace_padded_break() {
    let mut vm = new_parsed_test_vm(
        "https://forward-delete-separator.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  function check(html, expected, boundary) {
    box.innerHTML = html;
    const before = box.innerHTML;
    const text = box.firstChild.nodeType === 3 ? box.firstChild : box.firstChild.firstChild;
    const kept = document.createRange();
    kept.setStart(text, 1);
    kept.setEnd(text, 3);
    if (boundary === "text") selection.collapse(text, 3);
    else selection.collapse(text.parentNode, 1);
    if (!document.execCommand("forwardDelete") || box.innerHTML !== expected ||
        kept.startContainer !== text || kept.toString() !== "bc" ||
        !selection.isCollapsed || selection.anchorNode !== text || selection.anchorOffset !== 3 ||
        !document.execCommand("undo") || box.innerHTML !== before ||
        !document.execCommand("redo") || box.innerHTML !== expected ||
        !document.execCommand("insertText", false, "X") || box.innerHTML !== expected.replace("abc", "abcX"))
      failures.push([html, boundary, box.innerHTML, selection.anchorOffset]);
  }
  for (const boundary of ["text", "element"]) {
    check("abc<span><br></span><p><br></p>", "abc", boundary);
    check("abc<span><b><br></b></span><p>def</p>", "abcdef", boundary);
    check("abc<span><br></span> <p><span><br></span></p>", "abc", boundary);
    check("<p>abc<br> </p> <p><br></p>", "<p>abc</p>", boundary);
    check("<p>abc<span><b><br> </b></span></p><p>def</p>", "<p>abcdef</p>", boundary);
    check("<p>abc<br>\t\n</p><p>def</p>", "<p>abcdef</p>", boundary);
    check("abc<span><br></span>def<p>ghi</p>", "abcdef<p>ghi</p>", boundary);
    check("<p>abc<br>&nbsp;</p><p>def</p>", "<p>abc&nbsp;</p><p>def</p>", boundary);
    check("<pre>abc<br> </pre><p>def</p>", "<pre>abc </pre><p>def</p>", boundary);
  }
  box.innerHTML = "<p>abc<br><!--keep--></p><p>def</p>";
  const comment = box.firstChild.lastChild;
  selection.collapse(box.firstChild, 1);
  if (!document.execCommand("forwardDelete") || box.innerHTML !== "<p>abc<!--keep-->def</p>" ||
      box.firstChild.childNodes[1] !== comment)
    failures.push(["terminal break", box.innerHTML]);
  return JSON.stringify(failures);
})()
"#).expect("joining across a line break");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_keeps_live_ranges_and_styles_when_merging_blocks() {
    let mut vm = new_storage_html_test_vm("https://exec-command-delete-block-style.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  document.body.append(host);
  host.focus();
  const selection = getSelection();
  host.innerHTML = '<p style="color: blue">foo<b>bar</b></p><p>baz</p>';
  const left = host.firstChild;
  const text = left.firstChild;
  const inside = document.createRange();
  inside.setStart(text, 1);
  inside.setEnd(text, 3);
  const between = document.createRange();
  between.setStart(left, 1);
  between.collapse(true);
  selection.collapse(host.lastChild.firstChild, 0);
  const wrapped = document.execCommand("delete") &&
    left.firstChild.contains(text) &&
    inside.startContainer === text && inside.startOffset === 1 &&
    inside.endContainer === text && inside.endOffset === 3 &&
    inside.toString() === "oo" &&
    between.startContainer === left.firstChild && between.startOffset === 1;

  host.innerHTML = '<div style="color: blue"><div contenteditable="false">keep</div>foo</div><div>bar</div>';
  const retained = host.firstChild;
  const uneditable = retained.firstChild;
  const suffix = host.lastChild.firstChild;
  const suffixColor = getComputedStyle(suffix.parentNode).color;
  selection.collapse(retained.lastChild, 3);
  const preserved = document.execCommand("forwardDelete") &&
    uneditable.parentNode === retained && uneditable.textContent === "keep" &&
    getComputedStyle(uneditable).color === "rgb(0, 0, 255)" &&
    getComputedStyle(suffix.parentNode).color === suffixColor &&
    host.childNodes.length === 1;
  return wrapped && preserved;
})()
"#,
        )
        .expect("joining blocks should retain existing formatting and live ranges");
    assert_eq!(result, "true");
}

#[test]
fn exec_command_delete_joins_inline_content_after_a_wrapped_break() {
    let mut vm = new_parsed_test_vm(
        "https://delete-wrapped-break.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  box.focus();
  const selection = getSelection();
  const failures = [];
  function check(before, after, atStart = false) {
    box.innerHTML = '<p><span style="color:blue">' + before + '</span></p><span style="color:red">bar</span>';
    const original = box.innerHTML;
    const paragraph = box.firstChild, left = paragraph.firstChild, right = box.lastChild;
    const text = document.createTreeWalker(left, NodeFilter.SHOW_TEXT).nextNode();
    const kept = new Range();
    kept.setStart(text, 1);
    kept.setEnd(text, 3);
    const expected = '<p><span style="color:blue">' + after + '</span>' + right.outerHTML + '</p>';
    const incoming = right.firstChild;
    selection.collapse(incoming, 0);
    if (!document.execCommand("delete") || box.innerHTML !== expected ||
        paragraph.firstChild !== left || paragraph.lastChild !== right ||
        kept.startContainer !== text || kept.toString() !== "oo" ||
        !selection.isCollapsed || selection.anchorNode !== (atStart ? incoming : text) ||
        selection.anchorOffset !== (atStart ? 0 : 3) ||
        document.queryCommandValue("foreColor") !== (atStart ? "rgb(255, 0, 0)" : "rgb(0, 0, 255)") ||
        !document.execCommand("undo") || box.innerHTML !== original ||
        !document.execCommand("redo") || box.innerHTML !== expected)
      failures.push([before, box.innerHTML, selection.anchorOffset]);
  }
  check("foo<br>", "foo");
  check("<b><em>foo<br></em></b>", "<b><em>foo</em></b>");
  check("foo<b><i><br></i></b>", "foo");
  check("foo<br><!--keep-->", "foo<!--keep-->");
  check("foo<br><br>", "foo<br>", true);
  return JSON.stringify(failures);
})()
"#).expect("joining a paragraph with inline text after a wrapped line break");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_limits_block_styles_to_the_original_text_when_joining_inline_content() {
    let mut vm = new_parsed_test_vm(
        "https://delete-inline-suffix.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  box.focus();
  const selection = getSelection();
  const failures = [];
  for (const css of [false, true]) {
    document.execCommand("styleWithCSS", false, String(css));
    for (const command of ["delete", "forwardDelete"]) {
      for (const html of [
        '<p style="color:blue">foo</p>bar',
        '<div style="color:blue"><p style="color:green">foo</p></div>bar',
        '<div style="color:blue"><p>foo</p></div>bar'
      ]) {
        box.innerHTML = html;
        const paragraph = box.querySelector("p");
        const text = paragraph.firstChild, suffix = box.lastChild;
        const color = getComputedStyle(paragraph).color;
        const inside = new Range();
        inside.setStart(text, 1);
        inside.setEnd(text, 3);
        if (command === "delete") selection.collapse(suffix, 0);
        else selection.collapse(text, 3);
        const ok = document.execCommand(command);
        const wrapper = text.parentElement;
        if (!ok || wrapper.localName !== (css ? "span" : "font") ||
            wrapper.parentNode !== paragraph || wrapper.nextSibling !== suffix ||
            getComputedStyle(wrapper).color !== color ||
            paragraph.hasAttribute("style") || box.firstChild.hasAttribute("style") ||
            selection.anchorNode !== text || selection.anchorOffset !== 3 ||
            inside.startContainer !== text || inside.toString() !== "oo")
          failures.push([css, command, html, box.innerHTML]);
      }
    }
  }
  document.execCommand("styleWithCSS", false, "false");
  box.innerHTML = '<p style="font-weight:bold;font-style:italic;text-decoration:underline;text-align:center">foo</p>bar';
  const original = box.innerHTML;
  selection.collapse(box.lastChild, 0);
  document.execCommand("delete");
  const joined = box.innerHTML;
  const p = box.firstChild;
  if (p.style.textAlign !== "center" || p.style.fontWeight || p.style.fontStyle ||
      p.style.textDecoration || p.lastChild.data !== "bar" ||
      !["b", "i", "u"].every(tag => p.querySelector(tag)?.textContent === "foo") ||
      !document.execCommand("undo") || box.innerHTML !== original ||
      !document.execCommand("redo") || box.innerHTML !== joined)
    failures.push(["formatting", joined, box.innerHTML]);

  box.innerHTML = '<div style="color:blue"><p style="color:green">keep</p><p>foo</p></div>bar';
  const keep = box.querySelector("p").firstChild;
  const last = box.firstChild.lastChild;
  selection.collapse(box.lastChild, 0);
  if (!document.execCommand("delete") || keep.parentNode !== box.querySelector("p") ||
      last.firstChild.textContent !== "foo" || last.lastChild.data !== "bar" ||
      getComputedStyle(last.firstChild).color !== "rgb(0, 0, 255)")
    failures.push(["sibling paragraph", box.innerHTML]);

  box.innerHTML = '<div style="color:blue"><div contenteditable="false">keep</div><p>foo</p></div>bar';
  const locked = box.firstChild.firstChild, suffix = box.lastChild;
  const color = getComputedStyle(box).color;
  selection.collapse(suffix, 0);
  if (!document.execCommand("delete") || locked.parentNode !== box.firstChild ||
      getComputedStyle(locked).color !== "rgb(0, 0, 255)" ||
      getComputedStyle(suffix.parentElement).color !== color)
    failures.push(["noneditable", box.innerHTML]);
  return JSON.stringify(failures);
})()
"#).expect("joining trailing inline content");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_forward_delete_retains_the_paragraph_in_the_following_list() {
    let mut vm = new_parsed_test_vm(
        "https://delete-to-list.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div"), selection = getSelection(), failures = [];
  box.focus();
  for (const tag of ["ol", "ul"]) {
    for (const backward of [false, true]) {
      const first = "<" + tag + "><li>one</li></" + tag + ">";
      const rest = "<" + tag + ' class="keep"><li><p>word</p><p>two</p></li><li>three</li></' + tag + ">";
      box.innerHTML = first + "<p>drop</p>" + rest;
      const before = box.innerHTML;
      const [previous, removed, list] = box.children;
      const item = list.firstChild, paragraph = item.firstChild, text = paragraph.firstChild;
      const other = document.createRange();
      other.setStart(text, 1);
      other.setEnd(text, 3);
      if (backward) selection.setBaseAndExtent(text, 0, removed.firstChild, 0);
      else selection.setBaseAndExtent(removed.firstChild, 0, text, 0);
      const events = [];
      box.oninput = e => events.push(e.inputType);
      if (!document.execCommand("forwardDelete") || box.innerHTML !== first + rest ||
          box.firstChild !== previous || previous.nextSibling !== list || removed.isConnected ||
          list.firstChild !== item || item.firstChild !== paragraph || paragraph.firstChild !== text ||
          !selection.isCollapsed || selection.anchorNode !== text || selection.anchorOffset !== 0 ||
          other.startContainer !== text || other.toString() !== "or" || events.join() !== "deleteContentForward")
        failures.push([tag, backward, "delete", box.innerHTML, events]);
      if (!document.execCommand("undo") || box.innerHTML !== before ||
          selection.getRangeAt(0).toString() !== "drop" || selection.toString() !== "drop\n\n" ||
          selection.direction !== (backward ? "backward" : "forward") ||
          !document.execCommand("redo") || box.innerHTML !== first + rest ||
          !document.execCommand("insertText", false, "X") ||
          box.innerHTML !== first + rest.replace("word", "Xword"))
        failures.push([tag, backward, "history", box.innerHTML]);
    }
  }

  for (const [command, left, right, contents, expected] of [
    ["forwardDelete", 0, 1, "<p>word</p>", "<ol><li><p>ord</p></li></ol>"],
    ["forwardDelete", 2, 0, "<p>word</p>", "<p>drword</p>"],
    ["forwardDelete", 0, 4, "<p>word</p>", "<p><br></p>"],
    ["forwardDelete", 0, 0, "word", "<p>word</p>"],
    ["delete", 0, 0, "<p>word</p>", "<p>word</p>"],
  ]) {
    box.innerHTML = "<p>drop</p><ol><li>" + contents + "</li></ol>";
    selection.setBaseAndExtent(box.firstChild.firstChild, left, (box.querySelector("li p") ||
        box.querySelector("li")).firstChild, right);
    if (!document.execCommand(command) || box.innerHTML !== expected)
      failures.push([command, left, right, contents, box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_forward_delete_keeps_the_caret_in_the_following_list_paragraph() {
    let mut vm = new_parsed_test_vm(
        "https://delete-key-to-list.test/",
        "<!doctype html><div contenteditable><p>drop</p><ul><li><p>keep</p></li></ul></div>",
    );
    vm.eval(r#"
        const box = document.querySelector("div"), selection = getSelection();
        box.focus();
        const from = box.firstChild.firstChild, list = box.lastChild, to = list.querySelector("p").firstChild;
        selection.setBaseAndExtent(from, 0, to, 0);
        const events = [];
        box.onbeforeinput = event => {
          const [range] = event.getTargetRanges();
          events.push(range.startContainer === from && range.startOffset === 0 &&
                      range.endContainer === to && range.endOffset === 0);
        };
        box.oninput = event => events.push(event.inputType);
    "#).unwrap();
    vm.dispatch_key_event("keydown", "Delete", "Delete", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"
        box.firstChild === list && box.innerHTML === "<ul><li><p>keep</p></li></ul>" &&
        selection.isCollapsed && selection.anchorNode === to && selection.anchorOffset === 0 &&
        events.join() === "true,deleteContentForward"
    "#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn exec_command_delete_joins_adjacent_lists_and_preserves_their_ranges() {
    let mut vm = new_storage_html_test_vm("https://exec-command-delete-list-join.test/");
    let result = vm
        .eval(
            r##"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  document.body.append(host);
  host.focus();
  const selection = getSelection();
  host.innerHTML = '<ol id="retained"><li>one</li></ol><p><br></p><ol id="removed"><li><b>two</b></li></ol>';
  const [left, gap, right] = host.children;
  const firstText = left.firstChild.firstChild;
  const item = right.firstChild;
  const text = item.firstChild.firstChild;
  const inside = document.createRange();
  inside.setStart(text, 1);
  inside.setEnd(text, 3);
  const items = document.createRange();
  items.selectNodeContents(right);
  selection.collapse(gap, 0);
  const merged = document.execCommand("delete") &&
    host.children.length === 1 && host.firstChild === left && left.id === "retained" &&
    left.lastChild === item && !right.isConnected &&
    inside.startContainer === text && inside.startOffset === 1 && inside.toString() === "wo" &&
    items.startContainer === left && items.startOffset === 1 &&
    items.endContainer === left && items.endOffset === 2 && items.toString() === "two" &&
    selection.isCollapsed && selection.anchorNode === firstText && selection.anchorOffset === 3;

  host.innerHTML = '<ol><li>one</li></ol><ol id="separate"><li>two</li></ol>';
  const separate = host.lastChild;
  selection.collapse(host.firstChild.firstChild.firstChild, 2);
  const local = document.execCommand("delete") &&
    host.children.length === 2 && host.lastChild === separate && host.firstChild.textContent === "oe";

  host.innerHTML = '<ol><li>one</li></ol><p><br></p><ol contenteditable="false"><li>keep</li></ol>';
  const uneditable = host.lastChild;
  selection.collapse(host.children[1], 0);
  const protected = document.execCommand("delete") &&
    host.children.length === 2 && host.lastChild === uneditable && uneditable.textContent === "keep";
  return merged && local && protected;
})()
"##,
        )
        .expect("deletion should join matching lists and retain live range positions");
    assert_eq!(result, "true");
}

#[test]
fn exec_command_delete_removes_combining_marks_and_jamo_one_at_a_time() {
    let mut vm = new_parsed_test_vm(
        "https://delete-combining-marks.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const box = document.querySelector("div");
  box.focus();
  const sel = getSelection();
  const failures = [];
  function check(before, after, forward = false) {
    box.textContent = "x" + before + "y";
    const text = box.firstChild;
    sel.collapse(text, forward ? 1 : 1 + before.length);
    const command = forward ? "forwardDelete" : "delete";
    if (!document.execCommand(command) || box.textContent !== "x" + after + "y" ||
        !sel.isCollapsed || sel.anchorNode !== text || sel.anchorOffset !== 1 + after.length)
      failures.push([command, before, box.textContent, sel.anchorOffset]);
  }
  for (const [before, after] of [
    ["o\u0308", "o"], ["o\u0308\u0327", "o\u0308"],
    ["\u05e9\u05c1\u05b8", "\u05e9\u05c1"], ["\u0646\u064e\u0651", "\u0646\u064e"],
    ["\u0915\u093f", "\u0915"], ["x\u20dd", "x"],
    ["\u{10400}\u{1d165}", "\u{10400}"], ["\ud800\u0301", "\ud800"],
    ["👍🏽\u0308", "👍🏽"], ["a\u20e3", "a"],
    ["\u1100\u1101", "\u1100"], ["\u1100\u1161", "\u1100"],
    ["\u1100\u1161\u11a8", "\u1100\u1161"], ["가\u11a8", "가"],
    ["\ua960\ud7b0\ud7cb", "\ua960\ud7b0"]
  ]) check(before, after);
  for (const whole of ["ö", "각", "😀", "👩‍🚀", "👍🏽", "🇵🇱", "❤️", "漢\u{e0100}", "1️⃣", "#\u20e3"])
    check(whole, "");
  check("o\u0308\u0327", "", true);
  check("\u1100\u1161\u11a8", "", true);

  box.innerHTML = "<b>o\u0308\u0327</b>y";
  sel.collapse(box.lastChild, 0);
  if (!document.execCommand("delete") || box.innerHTML !== "<b>o\u0308</b>y" ||
      !document.execCommand("delete") || box.innerHTML !== "<b>o</b>y" ||
      !document.execCommand("undo") || box.innerHTML !== "<b>o\u0308</b>y" ||
      !document.execCommand("redo") || box.innerHTML !== "<b>o</b>y")
    failures.push(["history", box.innerHTML]);
  return JSON.stringify(failures);
})()
"##,
        )
        .expect("deleting combining marks and conjoining jamo");
    assert_eq!(result, "[]");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_backspace_reports_one_hangul_jamo_per_keypress() {
    let mut vm = new_parsed_test_vm(
        "https://backspace-jamo.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        editor.textContent = "😀\u1100\u1161\u11a8";
        const text = editor.firstChild, sel = getSelection(), ranges = [];
        sel.collapse(text, text.length);
        editor.onbeforeinput = event => {
          const [range] = event.getTargetRanges();
          ranges.push([range.startContainer === text, range.startOffset,
                       range.endContainer === text, range.endOffset]);
          if (ranges.length === 1) event.preventDefault();
        };
    "#,
    )
    .unwrap();
    let mut press = |key| {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        vm.eval("JSON.stringify([editor.textContent, sel.anchorOffset, ranges.at(-1)])")
            .unwrap()
    };
    assert_eq!(press("ArrowLeft"), r#"["😀각",2,null]"#);
    assert_eq!(press("ArrowRight"), r#"["😀각",5,null]"#);
    assert_eq!(press("Backspace"), r#"["😀각",5,[true,4,true,5]]"#);
    assert_eq!(press("Backspace"), r#"["😀가",4,[true,4,true,5]]"#);
    assert_eq!(press("Backspace"), r#"["😀ᄀ",3,[true,3,true,4]]"#);
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_backspace_reports_only_the_mark_being_removed() {
    let mut vm = new_parsed_test_vm(
        "https://backspace-combining-marks.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        editor.textContent = "a\u{10400}\u{1d165}\u0301b";
        const text = editor.firstChild, sel = getSelection(), events = [];
        sel.collapse(text, 6);
        editor.onbeforeinput = event => {
          const [range] = event.getTargetRanges();
          events.push([event.inputType, range.startContainer === text, range.startOffset,
                       range.endContainer === text, range.endOffset]);
        };
    "#,
    )
    .unwrap();
    for key in ["ArrowLeft", "ArrowRight", "Backspace", "Backspace"] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
    }
    assert_eq!(
        vm.eval(
            r#"JSON.stringify([editor.textContent === "a\u{10400}b", sel.anchorOffset, events])"#
        )
        .unwrap(),
        r#"[true,3,[["deleteContentBackward",true,5,true,6],["deleteContentBackward",true,3,true,5]]]"#
    );
}

#[test]
fn exec_command_backspace_updates_block_boundaries_and_preserves_the_caret() {
    let mut vm = new_storage_html_test_vm("https://exec-command-backspace-block-boundary.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  document.body.append(host);
  host.focus();
  document.execCommand("defaultParagraphSeparator", false, "p");
  const selection = getSelection();
  const events = [];
  host.addEventListener("input", event => events.push(event.inputType));
  const cases = [
    ["foo<br><ol><li><b>bar</b></li><li>tail</li></ol>",
     "foo<p><b>bar</b></p><ol><li>tail</li></ol>"],
    ["<ol>\n<li><b>bar</b></li>\n</ol>", "<p><b>bar</b></p>"],
    ["<dl><dt><b>bar</b></dt><dd>tail</dd></dl>",
     "<p><b>bar</b></p><dl><dd>tail</dd></dl>"],
    ["<ol><li>foo</li><li><b>bar</b></li></ol>",
     "<ol><li>foo<br><b>bar</b></li></ol>"],
    ["foo<blockquote><p><b>bar</b></p><p>tail</p></blockquote>",
     "foo<p><b>bar</b></p><blockquote><p>tail</p></blockquote>"]
  ];
  const preserved = ["true", "plaintext-only"].every(mode => {
    host.contentEditable = mode;
    return cases.every(([before, expected]) => {
      host.innerHTML = before;
      const text = host.querySelector("b").firstChild;
      selection.collapse(text, 0);
      return document.execCommand("delete") && host.innerHTML === expected &&
        selection.isCollapsed && selection.anchorNode === text && selection.anchorOffset === 0;
    });
  });

  host.innerHTML = "<p>foo</p>bar";
  const left = host.firstChild.firstChild;
  selection.collapse(host.lastChild, 0);
  const joined = document.execCommand("delete") && host.innerHTML === "<p>foobar</p>" &&
    selection.isCollapsed && selection.anchorNode === left && selection.anchorOffset === 3;
  return JSON.stringify([preserved, joined, events.length,
    events.every(type => type === "deleteContentBackward")]);
})()
"#,
        )
        .expect("backspace should edit at block boundaries in both modes");
    assert_eq!(result, "[true,true,11,true]");
}

#[test]
fn exec_command_delete_joins_lines_before_removing_inline_objects() {
    let mut vm = new_parsed_test_vm(
        "https://delete-break-before-inline.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  box.focus();
  const sel = getSelection(), failures = [];
  for (const forward of [false, true]) {
    const command = forward ? "forwardDelete" : "delete";
    for (const inline of ["<img>", "<b><img></b>", "<img><img>", "<input>", '<img contenteditable="false">']) {
      const html = "<p>foo</p>" + inline + "<p>bar</p>";
      box.innerHTML = html;
      const left = box.firstChild, right = box.lastChild;
      const object = box.querySelector("img, input");
      const expected = forward ? "<p>foo" + inline + "</p><p>bar</p>" : "<p>foo</p>" + inline + "bar";
      sel.collapse(forward ? left.firstChild : right.firstChild, forward ? 3 : 0);
      if (!document.execCommand(command) || box.innerHTML !== expected ||
          box.querySelector("img, input") !== object || !sel.isCollapsed ||
          (forward && (sel.anchorNode !== left.firstChild || sel.anchorOffset !== 3)) ||
          !document.execCommand("undo") || box.innerHTML !== html ||
          !document.execCommand("redo") || box.innerHTML !== expected)
        failures.push([command, inline, box.innerHTML]);
    }

    box.innerHTML = "<p>foo<img>bar</p>";
    const p = box.firstChild, image = p.querySelector("img");
    sel.collapse(forward ? p.firstChild : p.lastChild, forward ? 3 : 0);
    if (!document.execCommand(command) || image.isConnected || box.innerHTML !== "<p>foobar</p>")
      failures.push([command, "same line", box.innerHTML]);
  }
  box.innerHTML = "<p>foo</p><img>more<br>tail";
  sel.collapse(box.firstChild.firstChild, 3);
  if (!document.execCommand("forwardDelete") || box.innerHTML !== "<p>foo<img>more</p>tail")
    failures.push(["next line", box.innerHTML]);
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("deleting paragraph breaks next to inline objects");
    assert_eq!(result, "[]");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_pads_a_line_emptied_by_a_replaced_element() {
    let mut vm = new_parsed_test_vm(
        "https://delete-replaced-element.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        const sel = getSelection();
        let correctRange;
        editor.onbeforeinput = event => {
          const [r] = event.getTargetRanges();
          const p = editor.firstChild;
          correctRange = r.startContainer === p && r.startOffset === 0 &&
                         r.endContainer === p && r.endOffset === 1;
        };
        function prepare(html, start, end) {
          editor.innerHTML = "<p>" + html + "</p>";
          const p = editor.firstChild;
          sel.setBaseAndExtent(p, start, p, end);
          correctRange = false;
        }
    "#,
    )
    .unwrap();
    for (key, html, start, end, expected) in [
        ("Backspace", "<img>", 0, 1, "<br>"),
        ("Delete", "<img>", 1, 0, "<br>"),
        ("Backspace", "<img>", 1, 1, "<br>"),
        ("Delete", "<img>", 0, 0, "<br>"),
        ("Backspace", "<input>", 0, 1, "<br>"),
        ("Delete", "<img><br>", 0, 1, "<br>"),
        ("Backspace", "<img>after", 0, 1, "after"),
        ("Delete", "<img hidden>", 0, 1, ""),
    ] {
        vm.eval(&format!("prepare('{html}', {start}, {end})"))
            .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("correctRange && sel.isCollapsed && editor.innerHTML")
                .unwrap(),
            format!("<p>{expected}</p>"),
            "{key} at {html} ({start}, {end})"
        );
        if expected == "<br>" {
            assert_eq!(
                vm.eval("sel.anchorNode === editor.firstChild && sel.anchorOffset === 0")
                    .unwrap(),
                "true",
                "{key} at {html}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_excludes_the_adjacent_image_from_the_paragraph_break() {
    for (key, expected) in [
        ("Delete", "<p>foo<img></p><p>bar</p>"),
        ("Backspace", "<p>foo</p><img>bar"),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://delete-break-next-to-image.test/",
            "<!doctype html><div contenteditable><p>foo</p><img><p>bar</p></div>",
        );
        vm.eval(
            r#"
          const editor = document.querySelector("div");
          const left = editor.firstChild.firstChild, right = editor.lastChild.firstChild;
          const image = editor.querySelector("img");
          editor.focus();
          let correctRange = false;
          editor.onbeforeinput = event => {
            const [r] = event.getTargetRanges();
            correctRange = event.inputType === "deleteContentForward"
              ? r.startContainer === left && r.startOffset === 3 &&
                r.endContainer === editor && r.endOffset === 1
              : event.inputType === "deleteContentBackward" &&
                r.startContainer === editor && r.startOffset === 2 &&
                r.endContainer === right && r.endOffset === 0;
          };
        "#,
        )
        .unwrap();
        vm.eval(if key == "Delete" {
            "getSelection().collapse(left, 3)"
        } else {
            "getSelection().collapse(right, 0)"
        })
        .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("correctRange && image.isConnected && editor.innerHTML")
                .unwrap(),
            expected,
            "{key}"
        );
    }
}

#[test]
fn exec_command_delete_edits_fallback_text_in_objects_without_data() {
    let mut vm = new_storage_html_test_vm("https://delete-object.test/");
    let failures = vm
        .eval(
            r#"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  document.body.append(host);
  host.focus();
  const selection = getSelection(), failures = [];
  for (const forward of [false, true]) {
    const command = forward ? "forwardDelete" : "delete";
    for (const data of [null, "", "   ", "about:blank"]) {
      host.innerHTML = "abc<object>def</object>ghi";
      const object = host.firstElementChild;
      if (data !== null) object.setAttribute("data", data);
      const html = host.innerHTML;
      const replaced = data === "about:blank";
      const expected = replaced ? "abcghi" : html.replace("def", forward ? "ef" : "de");
      if (forward) selection.collapse(host.firstChild, 3);
      else selection.collapse(host.lastChild, 0);
      if (!document.execCommand(command) || host.innerHTML !== expected ||
          (replaced ? object.isConnected : host.firstElementChild !== object) ||
          !document.execCommand("undo") || host.innerHTML !== html ||
          !document.execCommand("redo") || host.innerHTML !== expected)
        failures.push([command, data, host.innerHTML]);
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("delete next to an object");
    assert_eq!(failures, "[]");
}

#[test]
fn exec_command_delete_removes_meter_and_progress_as_whole_controls() {
    let mut vm = new_storage_html_test_vm("https://delete-indicators.test/");
    vm.eval(
        r#"
        const host = document.createElement("div");
        host.contentEditable = "true";
        document.body.append(host);
        host.focus();
        const selection = getSelection();
        function removeAdjacent(tag, forward) {
          host.innerHTML = "abc<" + tag + ">def</" + tag + ">ghi";
          const control = host.firstElementChild;
          if (forward) selection.collapse(host.firstChild, 3);
          else selection.collapse(host.lastChild, 0);
          const changed = document.execCommand(forward ? "forwardDelete" : "delete");
          const result = [changed, host.innerHTML, control.isConnected,
                          control.textContent, selection.isCollapsed];
          document.execCommand("insertText", false, "X");
          return result.concat(host.innerHTML).join("|");
        }
    "#,
    )
    .unwrap();
    for tag in ["meter", "progress"] {
        for forward in [true, false] {
            assert_eq!(
                vm.eval(&format!("removeAdjacent('{tag}', {forward})"))
                    .unwrap(),
                "true|abcghi|false|def|true|abcXghi",
                "{tag} forward={forward}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_deletion_preserves_the_fallback_text_of_a_leading_control() {
    for tag in ["meter", "progress"] {
        let mut vm = new_parsed_test_vm(
            "https://delete-indicators.test/",
            &format!("<!doctype html><div contenteditable><{tag}>abc</{tag}>xyz</div>"),
        );
        vm.eval(r#"
          const host = document.querySelector("div");
          const control = host.firstChild;
          host.focus();
          const log = [getSelection().anchorNode === host, getSelection().anchorOffset];
          host.onbeforeinput = event => {
            const [r] = event.getTargetRanges();
            log.push(r.startContainer === host, r.startOffset, r.endContainer === host, r.endOffset);
          };
        "#).unwrap();
        vm.dispatch_key_event("keydown", "Delete", "Delete", "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("log.concat(control.textContent, host.innerHTML).join('|')")
                .unwrap(),
            "true|0|true|0|true|1|abc|xyz",
            "{tag}"
        );
    }
}

#[test]
fn exec_command_delete_unwraps_the_preceding_anchor_without_losing_its_content() {
    let mut vm = new_storage_html_test_vm("https://delete-before-anchor.test/");
    vm.eval(
        r#"
        const host = document.createElement("div");
        host.contentEditable = "true";
        document.body.append(host);
        host.focus();
        const selection = getSelection();
        function unwrap(attrs) {
          host.innerHTML = "<span><a " + attrs + "><i>ab</i>cd</a></span>ef";
          const link = host.querySelector("a");
          const italic = link.firstChild;
          const text = italic.firstChild;
          const after = host.lastChild;
          const range = document.createRange();
          range.selectNodeContents(text);
          const contents = document.createRange();
          contents.selectNodeContents(link);
          selection.collapse(after, 0);
          const changed = document.execCommand("delete");
          return [changed, host.innerHTML, link.isConnected, italic === host.firstChild.firstChild,
                  selection.isCollapsed, selection.anchorNode === after, selection.anchorOffset,
                  range.startContainer === text, range.toString(),
                  contents.startContainer === host.firstChild, contents.toString()].join("|");
        }
    "#,
    )
    .unwrap();
    for attrs in ["", "name=target", "href=/", "name=target href=/"] {
        assert_eq!(
            vm.eval(&format!("unwrap('{attrs}')")).unwrap(),
            "true|<span><i>ab</i>cd</span>ef|false|true|true|true|0|true|ab|true|abcd",
            "{attrs}"
        );
    }
    assert_eq!(
        vm.eval(
            r#"
          host.innerHTML = "<a href='/'>abc</a>def";
          selection.collapse(host.firstChild.firstChild, 3);
          document.execCommand("delete");
          host.innerHTML
        "#
        )
        .unwrap(),
        r#"<a href="/">ab</a>def"#
    );
    assert_eq!(
        vm.eval(
            r#"
          host.innerHTML = "abc<a href='/'>def</a>";
          selection.collapse(host.firstChild, 3);
          document.execCommand("forwardDelete");
          host.innerHTML
        "#
        )
        .unwrap(),
        r#"abc<a href="/">ef</a>"#
    );
}

#[test]
fn exec_command_delete_includes_empty_inline_wrappers_on_the_way_to_content() {
    for command in ["delete", "forwardDelete"] {
        let mut vm = new_storage_html_test_vm("https://delete-empty-inline.test/");
        vm.eval(
            r#"
          const host = document.createElement("div");
          host.contentEditable = "true";
          document.body.append(host);
          host.focus();
          const selection = getSelection();
          function erase(command, gap) {
            host.innerHTML = "<b>abc</b>" + gap + "<i>def</i>";
            const from = host.firstChild.firstChild;
            const to = host.lastChild.firstChild;
            if (command === "delete") selection.collapse(to, 0);
            else selection.collapse(from, from.length);
            const changed = document.execCommand(command);
            return [changed, host.innerHTML, from.isConnected, to.isConnected,
                    selection.isCollapsed].join("|");
          }
        "#,
        )
        .unwrap();
        let backward = command == "delete";
        let expected = if backward {
            "<b>ab</b><i>def</i>"
        } else {
            "<b>abc</b><i>ef</i>"
        };
        for gap in [
            "<span></span>",
            "<em><span></span></em>",
            "<unknown></unknown>",
            "<b></b><i></i>",
        ] {
            assert_eq!(
                vm.eval(&format!("erase('{command}', '{gap}')")).unwrap(),
                format!("true|{expected}|true|true|true"),
                "{command} {gap}"
            );
        }
        let gap = if backward {
            "<br><span></span>"
        } else {
            "<span></span><br>"
        };
        assert_eq!(
            vm.eval(&format!("erase('{command}', '{gap}')")).unwrap(),
            "true|<b>abc</b><i>def</i>|true|true|true"
        );
        for gap in ["<span contenteditable=false></span>", "<img>"] {
            assert_eq!(
                vm.eval(&format!("erase('{command}', '{gap}')")).unwrap(),
                "true|<b>abc</b><i>def</i>|true|true|true",
                "{command} {gap}"
            );
        }
    }
}

#[test]
fn exec_command_delete_joins_editable_lines_across_noneditable_blocks() {
    for command in ["delete", "forwardDelete"] {
        let mut vm = new_storage_html_test_vm("https://delete-across-blocks.test/");
        vm.eval(
            r#"
          const host = document.createElement("div");
          host.contentEditable = "true";
          document.body.append(host);
          host.focus();
          const selection = getSelection();
          function erase(command, html) {
            host.innerHTML = html;
            const left = host.querySelector("b").firstChild;
            const right = host.querySelector("i");
            const locked = host.querySelector("[contenteditable=false]");
            const forward = command === "forwardDelete";
            selection.collapse(forward ? left : right.firstChild, forward ? left.length : 0);
            const changed = document.execCommand(command);
            return [changed, host.innerHTML, right.isConnected, locked.isConnected,
                    locked.textContent, selection.isCollapsed, selection.anchorNode === left,
                    selection.anchorOffset].join("|");
          }
        "#,
        )
        .unwrap();
        let item = "<li contenteditable=false>xyz</li>";
        for (html, expected) in [
            (
                "<p><b>a😀</b></p><ol contenteditable=false><li>xyz</li></ol><p><i>cd</i></p>",
                "<p><b>a😀</b><i>cd</i></p>",
            ),
            (
                "<p><b>a😀</b></p><ul>LOCK</ul><p><i>cd</i></p>",
                "<p><b>a😀</b><i>cd</i></p>",
            ),
            (
                "<ul><li><b>a😀</b></li>LOCK</ul><p><i>cd</i></p>",
                "<ul><li><b>a😀</b><i>cd</i></li></ul>",
            ),
            (
                "<p><b>a😀</b></p><ol>LOCK<li><i>cd</i></li><li>tail</li></ol>",
                "<p><b>a😀</b><i>cd</i></p><ol><li>tail</li></ol>",
            ),
            (
                "<ul><li><b>a😀</b></li> LOCK LOCK <li><i>cd</i></li></ul>",
                "<ul><li><b>a😀</b><i>cd</i></li></ul>",
            ),
        ] {
            let html = html.replace("LOCK", item);
            assert_eq!(
                vm.eval(&format!("erase('{command}', '{html}')")).unwrap(),
                format!("true|{expected}|true|false|xyz|true|true|3"),
                "{command} {html}"
            );
        }
        // Deleting an inline atom must not join its paragraph to another line.
        vm.eval(r#"
           host.innerHTML = "<p>before</p><p>ab<span contenteditable=false>xyz</span>cd</p><p>after</p>";
           const line = host.children[1];
        "#).unwrap();
        let point = if command == "delete" {
            "line.lastChild, 0"
        } else {
            "line.firstChild, 2"
        };
        assert_eq!(
            vm.eval(&format!(
                "selection.collapse({point}); document.execCommand('{command}'); host.innerHTML"
            ))
            .unwrap(),
            "<p>before</p><p>abcd</p><p>after</p>"
        );
    }
}

#[test]
fn exec_command_delete_leaves_an_editable_item_when_the_selection_covers_a_list() {
    for command in ["delete", "forwardDelete"] {
        let mut vm = new_storage_html_test_vm("https://delete-list-command.test/");
        vm.eval(
            r#"
            const host = document.createElement("div");
            host.contentEditable = "true";
            document.body.append(host);
            host.focus();
            const selection = getSelection();
            function prepare(tag) {
              host.innerHTML = "<" + tag + "><li value=4>abc<span>def</span>ghi</li>"
                + "<li>jk<b>lm</b>n</li></" + tag + ">";
              if (tag === "ol") selection.setBaseAndExtent(host, 1, host, 0);
              else selection.selectAllChildren(host);
            }
            "#,
        )
        .unwrap();
        for tag in ["ol", "ul"] {
            vm.eval(&format!("prepare('{tag}')")).unwrap();
            let result = vm
                .eval(&format!(
                    r#"(() => {{
                    const list = host.firstChild;
                    const first = list.firstChild;
                    const second = list.lastChild;
                    const changed = document.execCommand("{command}");
                    return [changed, list === host.firstChild, first === list.firstChild,
                            second.isConnected, list.innerHTML, selection.isCollapsed,
                            selection.anchorNode === first, selection.anchorOffset].join("|");
                }})()"#,
                ))
                .unwrap();
            assert_eq!(
                result, r#"true|true|true|false|<li value="4"><br></li>|true|true|0"#,
                "{command} {tag}"
            );
            assert_eq!(
                vm.eval(r#"document.execCommand("insertText", false, "next") && host.firstChild.firstChild.textContent"#).unwrap(),
                "next",
                "{command} {tag}"
            );
        }
        // A selected list beside another paragraph can be removed entirely.
        vm.eval(
            r#"
             host.innerHTML = "<p>before</p><ol><li>one</li><li>two</li></ol>";
             selection.setBaseAndExtent(host, 1, host, 2);
        "#,
        )
        .unwrap();
        assert_eq!(
            vm.eval(&format!(
                r#"document.execCommand("{command}") && host.innerHTML"#
            ))
            .unwrap(),
            "<p>before</p>",
            "{command}"
        );
    }
}

#[test]
fn exec_command_delete_keeps_an_editable_line_after_exiting_an_empty_list() {
    let mut vm = new_storage_html_test_vm("https://exec-command-delete-empty-list.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  document.body.append(host);
  host.focus();
  const selection = getSelection();

  function exitAndType(listTag, separator, inTable, initialContent) {
    document.execCommand("defaultParagraphSeparator", false, separator);
    const list = `<${listTag}><li>${initialContent}</li></${listTag}>`;
    host.innerHTML = inTable ? `<table><tr><td>${list}</td></tr></table>` : list;
    const parent = inTable ? host.querySelector("td") : host;
    selection.collapse(parent.querySelector("li"), 0);
    if (!document.execCommand("delete")) {
      return false;
    }
    const paragraph = parent.firstChild;
    if (paragraph.localName !== separator || paragraph.innerHTML !== "<br>" ||
        parent.childNodes.length !== 1 || selection.anchorNode !== paragraph ||
        selection.anchorOffset !== 0 || !selection.isCollapsed) {
      return false;
    }
    return document.execCommand("insertText", false, "x") &&
      parent.firstChild === paragraph && paragraph.innerHTML === "x" &&
      selection.anchorNode === paragraph.firstChild && selection.anchorOffset === 1;
  }

  return [false, true].every(inTable =>
    ["ol", "ul"].every(listTag =>
      ["div", "p"].every(separator =>
        ["", "<br>"].every(initialContent =>
          exitAndType(listTag, separator, inTable, initialContent)))));
})()
"#,
        )
        .expect("leaving an empty list should keep a paragraph available for typing");
    assert_eq!(result, "true");
}

#[test]
fn exec_command_delete_rebalances_spaces_in_the_surviving_text() {
    let mut vm = new_parsed_test_vm(
        "https://delete-spaces.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  editor.focus();
  for (const [prefix, suffix, expected] of [
    ["😀", "b", "\u00a0 \u00a0"],
    ["", "b", "\u00a0 \u00a0"],
    ["a", "", "\u00a0 \u00a0"],
    ["", "", "\u00a0 \u00a0"],
    ["a", "b", "\u00a0 "],
    ["a", "", "\u00a0\u00a0"],
    ["a", "b", " "],
    ["a", "", "\u00a0"],
  ]) {
    for (const command of ["delete", "forwardDelete", "range"]) {
      for (let i = 0; i <= expected.length; ++i) {
        const input = prefix + "\u00a0".repeat(expected.length + 1) + suffix;
        editor.textContent = input;
        const text = editor.firstChild;
        const offset = prefix.length + i;
        const tail = document.createRange();
        tail.setStart(text, text.length - suffix.length);
        tail.setEnd(text, text.length);
        selection.collapse(text, offset + (command === "forwardDelete" ? 0 : 1));
        if (command === "range") selection.extend(text, offset);
        const ok = document.execCommand(command === "range" ? "delete" : command);
        if (!ok || editor.firstChild !== text || text.data !== prefix + expected + suffix ||
            selection.anchorNode !== text || selection.anchorOffset !== offset || !selection.isCollapsed ||
            tail.startContainer !== text || tail.startOffset !== prefix.length + expected.length ||
            tail.toString() !== suffix) {
          failures.push([input, command, offset, text.data, selection.anchorOffset, tail.startOffset]);
        }
      }
    }
  }
  for (const [command, index, offset] of [["delete", 1, 1], ["forwardDelete", 0, 4]]) {
    editor.innerHTML = "<b>a&nbsp;&nbsp;&nbsp;</b><i>x&nbsp;&nbsp;&nbsp;c</i>";
    const before = editor.firstChild.firstChild;
    const after = editor.lastChild.firstChild;
    const observer = new MutationObserver(() => {});
    observer.observe(before, { characterData: true });
    selection.collapse([before, after][index], offset);
    document.execCommand(command);
    if (before.data !== "a\u00a0\u00a0\u00a0" || after.data !== "\u00a0 \u00a0c" ||
        observer.takeRecords().length) {
      failures.push([command, editor.innerHTML]);
    }
    observer.disconnect();
  }
  for (const [tag, gap] of [["b", "&nbsp;"], ["em", "&nbsp;"], ["span", " "]]) {
    editor.innerHTML = `<${tag}>abc </${tag}>&nbsp;def`;
    selection.collapse(editor.lastChild, 1);
    document.execCommand("delete");
    if (editor.innerHTML !== `<${tag}>abc${gap}</${tag}>def`) failures.push(editor.innerHTML);
  }
  return JSON.stringify(failures);
})()
"#).expect("deletion should preserve visible spaces and live offsets");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_rebalances_spaces_across_a_block_join() {
    let mut vm = new_parsed_test_vm(
        "https://join-spaces.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  const spaces = s => s.replaceAll("~", "\u00a0");
  const show = s => s.replaceAll("\u00a0", "~");
  editor.focus();
  for (const [prefix, suffix, expected] of [
    ["😀~~~", "~~~b", "😀~ ~ ~ b"],
    ["a~", "~b", "a~ b"],
    ["a~", "b", "a b"],
    ["a", "~b", "a b"],
    ["a~~~", "~~~", "a~ ~ ~~"],
    ["~", "~", "~~"],
  ]) {
    for (const command of ["delete", "forwardDelete", "range"]) {
      editor.innerHTML = spaces("<div>" + prefix + "</div><div>" + suffix + "</div>");
      const original = editor.innerHTML;
      const left = editor.firstChild.firstChild;
      const right = editor.lastChild.firstChild;
      const live = document.createRange();
      live.selectNodeContents(left);
      const observer = new MutationObserver(() => {});
      observer.observe(left, {characterData: true});
      observer.observe(right, {characterData: true});
      selection.collapse(left, left.length);
      if (command === "delete") selection.collapse(right, 0);
      if (command === "range") selection.extend(right, 0);
      const ok = document.execCommand(command === "range" ? "delete" : command);
      const changes = observer.takeRecords().map(record => record.target);
      observer.disconnect();
      if (!ok || editor.firstChild.firstChild !== left || left.nextSibling !== right ||
          show(editor.textContent) !== expected || left.length !== prefix.length ||
          live.startContainer !== left || live.endOffset !== prefix.length ||
          live.toString() !== left.data || !selection.isCollapsed ||
          selection.anchorNode !== left || selection.anchorOffset !== prefix.length ||
          changes.filter(node => node === left).length !== Number(prefix !== show(left.data)) ||
          changes.filter(node => node === right).length !== Number(suffix !== show(right.data))) {
        failures.push([prefix, suffix, command, editor.innerHTML, selection.anchorOffset, changes.length]);
      }
      const joined = editor.innerHTML;
      if (!document.execCommand("undo") || editor.innerHTML !== original ||
          !document.execCommand("redo") || editor.innerHTML !== joined) {
        failures.push(["history", prefix, suffix, command, editor.innerHTML]);
      }
    }
  }
  for (const command of ["delete", "forwardDelete"]) {
    editor.innerHTML = spaces("<div><br><div>~~~b</div></div>");
    const block = editor.firstChild.lastChild;
    selection.collapse(command === "delete" ? block.firstChild : editor.firstChild, 0);
    document.execCommand(command);
    if (!block.isConnected || show(editor.textContent) !== "~ ~b") failures.push([command, editor.innerHTML]);
  }
  for (const [markup, expected] of [
    ["<div><b>a~~~</b></div><div>~~~b</div>", "<div><b>a~ ~</b>~ ~b</div>"],
    ["<div><b>a~</b></div><div>~b</div>", "<div><b>a~</b>~b</div>"],
    ["<pre>a~~~</pre><pre>~~~b</pre>", "<pre>a~~~~~~b</pre>"]
  ]) {
    editor.innerHTML = spaces(markup);
    selection.collapse(editor.lastChild.firstChild, 0);
    document.execCommand("delete");
    if (editor.innerHTML.replaceAll("&nbsp;", "~") !== expected) failures.push([markup, editor.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#).expect("a paragraph join should preserve visible spaces and live offsets");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_at_adjacent_text_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://delete-adjacent-text.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  editor.focus();
  for (const gap of [0, 1, 2]) {
    for (const command of ["delete", "forwardDelete", "range"]) {
      for (const editLeft of [false, true]) {
        const left = new Text("😀\u00a0" + (editLeft ? "x" : ""));
        const right = new Text((editLeft ? "" : "x") + "yz");
        const empty = Array.from({length: gap}, () => new Text());
        editor.replaceChildren(left, ...empty, right);
        const tail = document.createRange();
        tail.setStart(right, right.length - 2);
        tail.setEnd(right, right.length);
        const text = editLeft ? left : right;
        const offset = editLeft ? 3 : 0;
        selection.collapse(text, offset + (command === "forwardDelete" ? 0 : 1));
        if (command === "range") selection.extend(text, offset);
        document.execCommand(command === "range" ? "delete" : command);
        if (editor.childNodes.length !== 2 || editor.firstChild !== left || editor.lastChild !== right ||
            left.data !== "😀\u00a0" || right.data !== "yz" || !selection.isCollapsed ||
            selection.anchorNode !== left || selection.anchorOffset !== 3 ||
            tail.startContainer !== right || tail.startOffset !== 0 || tail.toString() !== "yz") {
          failures.push([gap, command, editLeft, editor.innerHTML, selection.anchorOffset, tail.startOffset]);
        }
      }
    }
  }
  const left = new Text("ab");
  const empty = new Text();
  const right = new Text("cdef");
  editor.replaceChildren(left, empty, right);
  selection.collapse(empty, 0);
  document.execCommand("forwardDelete");
  if (left.nextSibling !== right || right.data !== "def" ||
      selection.anchorNode !== left || selection.anchorOffset !== 2) failures.push("empty caret");

  editor.replaceChildren(left, empty, right);
  selection.collapse(right, 1);
  document.execCommand("forwardDelete");
  if (left.nextSibling !== empty || empty.nextSibling !== right || right.data !== "df" ||
      selection.anchorNode !== right || selection.anchorOffset !== 1) failures.push("inside text");

  editor.innerHTML = "<span contenteditable=false>ab</span>cde";
  selection.collapse(editor.lastChild, 1);
  document.execCommand("delete");
  if (selection.anchorNode !== editor.lastChild || selection.anchorOffset !== 0) failures.push("non-editable sibling");
  return JSON.stringify(failures);
})()
"#).expect("deletion should preserve adjacent text and range offsets");
    assert_eq!(result, "[]");
}

#[test]
fn forward_delete_trims_exposed_segment_breaks_without_removing_inline_elements() {
    let mut vm = new_parsed_test_vm(
        "https://forward-delete-whitespace.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector('div');
  editor.focus();
  const selection = getSelection();
  for (const mode of ['normal', 'nowrap', 'pre', 'pre-wrap', 'pre-line', 'break-spaces']) {
    editor.style.whiteSpace = mode;
    editor.textContent = '😀\nbar';
    const text = editor.firstChild;
    selection.collapse(text, 0);
    const expected = mode === 'normal' || mode === 'nowrap' ? 'bar' : '\nbar';
    if (!document.execCommand('forwardDelete') || text.data !== expected ||
        selection.anchorNode !== text || selection.anchorOffset !== 0)
      return [mode, text.data, selection.anchorOffset].join('|');
  }
  editor.style.whiteSpace = 'normal';
  editor.innerHTML = 'x<br>f<i> \n</i><b>\tbar</b>';
  const original = editor.innerHTML;
  const italic = editor.querySelector('i'), bold = editor.querySelector('b');
  const range = document.createRange();
  range.setStart(bold.firstChild, 1);
  range.setEnd(bold.firstChild, 4);
  selection.collapse(editor.childNodes[2], 0);
  if (!document.execCommand('forwardDelete') || editor.innerHTML !== 'x<br><i></i><b>bar</b>' ||
      !italic.isConnected || !bold.isConnected || range.toString() !== 'bar' || range.startOffset !== 0)
    return 'cross-node: ' + editor.innerHTML + ' ' + range;
  if (!document.execCommand('undo') || editor.innerHTML !== original ||
      !document.execCommand('redo') || editor.innerHTML !== 'x<br><i></i><b>bar</b>')
    return 'history: ' + editor.innerHTML;
  for (const [html, expected] of [
    ['x<i>f\nbar</i>', 'x<i>\nbar</i>'],
    ['<i>f bar</i>', '<i>&nbsp;bar</i>'],
    ['f<b contenteditable="false">\nbar</b>', '<b contenteditable="false">\nbar</b>'],
    ['f<b style="white-space:pre">\nbar</b>', '<b style="white-space:pre">\nbar</b>']
  ]) {
    editor.innerHTML = html;
    selection.collapse(editor.querySelector('i')?.firstChild || editor.firstChild, 0);
    if (!document.execCommand('forwardDelete') || editor.innerHTML !== expected)
      return 'retained: ' + editor.innerHTML;
  }
  return 'ok';
})()
"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_delete_preserves_visible_whitespace_and_live_boundaries() {
    let mut vm = new_storage_html_test_vm("https://exec-command-delete-whitespace.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.createElement("div");
  editor.contentEditable = "true";
  document.body.append(editor);
  editor.focus();
  const selection = getSelection();

  editor.innerHTML = "<b>foo </b> bar";
  const left = editor.firstChild.firstChild;
  const right = editor.lastChild;
  const tracked = document.createRange();
  tracked.setStart(right, 1);
  tracked.setEnd(right, 4);
  selection.collapse(left, 3);
  document.execCommand("forwardDelete");
  const acrossNodes = editor.innerHTML === "<b>foo</b>bar" &&
    selection.anchorNode === left && selection.anchorOffset === 3 &&
    tracked.startContainer === right && tracked.startOffset === 0 && tracked.toString() === "bar";

  editor.innerHTML = "foo &nbsp;";
  selection.collapse(editor.firstChild, 5);
  document.execCommand("delete");
  const trailingSpace = editor.innerHTML === "foo&nbsp;" && selection.anchorOffset === 4;

  editor.innerHTML = "<div>foo </div><div> bar</div>";
  selection.collapse(editor.lastChild.firstChild, 0);
  document.execCommand("delete");
  const joined = editor.innerHTML === "<div>foobar</div>";

  editor.innerHTML = "<pre>foo  bar</pre>";
  selection.collapse(editor.firstChild.firstChild, 3);
  document.execCommand("forwardDelete");
  const preserved = editor.innerHTML === "<pre>foo bar</pre>";

  editor.innerHTML = "<b>foo&nbsp;</b> bar";
  selection.collapse(editor.lastChild, 1);
  document.execCommand("delete");
  const styled = editor.innerHTML === "<b>foo&nbsp;</b>bar";

  editor.innerHTML = "<div> abc</div>";
  selection.collapse(editor.firstChild.firstChild, 1);
  document.execCommand("delete");
  const unchanged = editor.innerHTML === "<div> abc</div>" && selection.anchorOffset === 1;
  return JSON.stringify([acrossNodes, trailingSpace, joined, preserved, styled, unchanged]);
})()
"#,
        )
        .expect("editing should preserve the visible spaces at the deletion point");
    assert_eq!(result, "[true,true,true,true,true,true]");
}

#[test]
fn exec_command_delete_preserves_inert_selection_endpoint_contents() {
    let mut vm = new_storage_test_vm("https://exec-command-delete-inert-selection.test/");

    let result = vm
        .eval(
            r##"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  (document.body || document.documentElement || document).appendChild(host);
  const selection = getSelection();

  function run(html, anchorSelector, anchorOffset, focusSelector, focusOffset) {
    host.innerHTML = html;
    host.focus();
    const initial = host.innerHTML;
    const anchor = host.querySelector(anchorSelector).firstChild;
    const focus = host.querySelector(focusSelector).firstChild;
    selection.setBaseAndExtent(anchor, anchorOffset, focus, focusOffset);
    document.execCommand("delete");
    return `${initial}=>${host.innerHTML}`;
  }

  const noDelete = run(
    '<span id="a" inert>abc</span><span id="b">def</span>',
    "#a",
    1,
    "#b",
    2
  );
  const keepFocusInert = run(
    '<span id="a">abc</span><span id="b" inert>def</span>',
    "#a",
    1,
    "#b",
    2
  );
  const keepReverseFocusInert = run(
    '<span id="a" inert>def</span><span id="b">abc</span>',
    "#b",
    2,
    "#a",
    1
  );

  host.innerHTML = 'a<span id="inert" inert>XYZ</span>f';
  const before = host.firstChild;
  const after = host.lastChild;
  selection.setBaseAndExtent(before, 1, after, 0);
  document.execCommand("delete");
  const deleteContained = host.innerHTML;

  return [
    noDelete,
    host.querySelector("#inert") === null && deleteContained === "af",
    /<span id="b" inert="">def<\/span>/.test(keepFocusInert),
    /<span id="a" inert="">def<\/span>/.test(keepReverseFocusInert)
  ].join("|");
})()
"##,
        )
        .expect("execCommand delete inert selection probe should evaluate");

    assert_eq!(
        result,
        r#"<span id="a" inert="">abc</span><span id="b">def</span>=><span id="a" inert="">abc</span><span id="b">def</span>|true|true|true"#
    );
}
#[test]
fn exec_command_insert_text_edits_focused_text_controls_and_contenteditable() {
    let mut vm = new_storage_test_vm("https://exec-command-insert-text.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement("html"));
  const body = document.body || html.appendChild(document.createElement("body"));
  const elements = [
    document.createElement("input"),
    document.createElement("textarea"),
    document.createElement("div")
  ];
  elements[2].contentEditable = "true";
  body.append(...elements);

  return elements.map(element => {
    const events = [];
    element.addEventListener("beforeinput", event => {
      events.push("beforeinput");
      event.preventDefault();
    });
    element.addEventListener("textInput", () => events.push("textInput"));
    element.addEventListener("input", () => events.push("input"));
    element.focus();
    const returned = document.execCommand("insertText", false, "a");
    const value = "value" in element ? element.value : element.textContent;
    return [element.localName, returned, value, events.join(",")].join(":");
  }).join("|");
})()
"#,
        )
        .expect("execCommand insertText probe should evaluate");

    assert_eq!(
        result,
        "input:true:a:input|textarea:true:a:input|div:true:a:input"
    );
}
#[test]
fn selection_contains_node_tracks_slot_assignment_without_changing_dom_ranges() {
    let mut vm = new_parsed_test_vm(
        "https://selection-slot.test/",
        "<!doctype html><div><span>light</span></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div"), light = host.firstChild;
        const shadow = host.attachShadow({mode: "closed"});
        shadow.innerHTML = '<slot name="a"><b>fallback</b></slot>';
        const fallback = shadow.firstChild.firstChild;
        const sel = getSelection();
        function check(text) {
          return [sel.containsNode(text), sel.containsNode(text, true),
                  sel.getRangeAt(0).comparePoint(text, 0)].join();
        }
        sel.selectAllChildren(light);
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("check(light.firstChild)").unwrap(), "false,false,0");
    assert_eq!(
        vm.eval("light.slot = 'a'; check(light.firstChild)")
            .unwrap(),
        "true,true,0"
    );
    assert_eq!(
        vm.eval("sel.selectAllChildren(fallback); check(fallback.firstChild)")
            .unwrap(),
        "false,false,0"
    );
    assert_eq!(
        vm.eval("light.removeAttribute('slot'); check(fallback.firstChild)")
            .unwrap(),
        "true,true,0"
    );
}

#[test]
fn selection_methods_validate_node_arguments_before_inspecting_ranges() {
    let mut vm = new_storage_html_test_vm("https://selection-boundary-nodes.test/");
    let result = vm.eval(r##"
        (() => {
            const s = getSelection();
            const text = document.createTextNode('abc');
            document.body.append(text);
            let reads = 0;
            const offset = {valueOf() { reads++; return 0; }};
            for (const node of [{}, Object.create(Node.prototype)]) {
              for (const [name,args] of [['collapse',[node,offset]], ['setPosition',[node,offset]], ['selectAllChildren',[node]], ['setBaseAndExtent',[text,0,node,offset]], ['extend',[node,offset]]]) {
                s.removeAllRanges();
                try { s[name](...args); return name; }
                catch (e) { if (!(e instanceof TypeError) || reads || s.rangeCount) return name + ' order'; }
              }
            }
            try { s.extend(text); return 'empty'; }
            catch (e) { if (e.name !== 'InvalidStateError') return e.name; }
            s.extend(text,{valueOf() {s.collapse(text, 0);return 2;}});
            if (s.toString() !== 'ab') return 'anchor';
            s.setPosition(null);
            return s.rangeCount === 0 ? 'ok' : 'clear';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn live_selection_observes_cascaded_content_visibility() {
    let mut vm = new_storage_html_test_vm("https://selection-computed-content-visibility.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const h=document.body.appendChild(document.createElement('div'));
            const style=document.head.appendChild(document.createElement('style'));
            style.textContent='.force {content-visibility: visible !important}';
            h.innerHTML='start<div class="force" style="content-visibility:hidden">YES</div>end';
            const s=getSelection();s.selectAllChildren(h);
            if(String(s)!=='start\nYES\nend')return 'visible override';
            style.textContent='.force {content-visibility: hidden !important}';
            h.firstElementChild.style.contentVisibility='visible';
            if(String(s)!=='startend')return 'hidden override';
            return s.getRangeAt(0).toString()==='startYESend'?'ok':'range';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_preserves_non_breaking_and_typographic_spaces_during_collapse() {
    let mut vm = new_storage_html_test_vm("https://selection-spaces.test/");
    vm.eval(
        r#"
            const box = document.createElement("div");
            box.innerHTML = "<span>&nbsp;A   B&nbsp;</span><span>&nbsp;</span><span>C\u2003D\u202f</span>";
            document.body.appendChild(box);
            const range = document.createRange();
            range.selectNodeContents(box);
            const selection = getSelection();
            selection.addRange(range);
        "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    assert_eq!(
        vm.eval("String(selection)").unwrap(),
        "\u{a0}A B\u{a0}\u{a0}C\u{2003}D\u{202f}"
    );
    assert_eq!(
        vm.eval("String(range)").unwrap(),
        "\u{a0}A   B\u{a0}\u{a0}C\u{2003}D\u{202f}"
    );
    vm.eval("range.selectNodeContents(box.children[1])")
        .unwrap();
    assert_eq!(vm.eval("String(selection)").unwrap(), "\u{a0}");
}

#[test]
fn selection_to_string_preserves_a_space_at_a_partial_range_end() {
    let mut vm = new_parsed_test_vm(
        "https://selection-partial-space.test/",
        "<!doctype html><div></div>",
    );
    vm.eval(
        r#"
const block = document.querySelector("div");
block.innerHTML = "one <span>two</span> ";
const selection = getSelection();
selection.selectAllChildren(block);
"#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    assert_eq!(vm.eval("String(selection)").unwrap(), "one two");
    assert_eq!(
        vm.eval("String(selection.getRangeAt(0))").unwrap(),
        "one two "
    );
    vm.eval("selection.extend(block.firstChild, 4)").unwrap();
    assert_eq!(vm.eval("String(selection)").unwrap(), "one ");
    vm.eval("selection.setBaseAndExtent(block.firstChild, 4, block, 0)")
        .unwrap();
    assert_eq!(vm.eval("String(selection)").unwrap(), "one ");

    vm.eval("block.style.whiteSpace = 'pre-wrap'; selection.selectAllChildren(block)")
        .unwrap();
    vm.publish_layout_for_test().unwrap();
    assert_eq!(vm.eval("String(selection)").unwrap(), "one two ");
}

#[test]
fn selection_contains_node_uses_native_node_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://selection-node.test/",
        "<!doctype html><p><span>text</span></p>",
    );
    let result = vm
        .eval(
            r#"
        const sel = getSelection(), span = document.querySelector("span");
        const text = span.firstChild;
        sel.setBaseAndExtent(text, 1, text, 3);
        const unexpected = () => { throw new Error("unexpected property access"); };
        Object.defineProperty(text, "nodeType", {get: unexpected});
        Object.defineProperty(span, "parentNode", {get: unexpected});
        let rejected = false;
        try { sel.containsNode({}); } catch (e) { rejected = e instanceof TypeError; }
        [sel.containsNode(text), sel.containsNode(text, true), sel.containsNode(span, true),
         sel.containsNode(document.createAttribute("title")), rejected].join();
        "#,
        )
        .unwrap();
    assert_eq!(result, "false,true,true,false,true");
}

#[test]
fn exec_command_delete_keeps_the_typing_position_in_surviving_inline_content() {
    let mut vm = new_parsed_test_vm(
        "https://nonempty-line.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  document.execCommand("styleWithCSS", false, "true");
  for (const html of ["a<b><i>kept</i>abc</b>b", "<p><i><img>abc</i></p>", "<p><b><br>abc</b></p>",
                      '<blockquote><font color="blue">abc</font></blockquote>']) {
    host.innerHTML = html;
    host.focus();
    const wrapper = host.querySelector("b, i, font");
    const text = wrapper.lastChild;
    getSelection().setBaseAndExtent(text, 0, text, 3);
    if (!document.execCommand("delete") || !document.execCommand("insertText", false, "x")
        || !wrapper.isConnected || host.innerHTML !== html.replace("abc", "x"))
      return host.innerHTML;
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn typing_consumes_only_a_lone_editable_padding_break() {
    let mut vm = new_storage_html_test_vm("https://typing-padding-break.test/");
    let result = vm.eval(r##"
        (() => {
            const host = document.body.appendChild(document.createElement('div'));
            host.contentEditable = 'true';
            host.focus();
            const s = getSelection();
            for (const [markup, expected, padding] of [
              ['<br>', 'X', true], ['<p><br></p>', '<p>X</p>', true],
              ['<br>after', 'X<br>after', false], ['<br><br>', 'X<br><br>', false],
              ['<br contenteditable="false">','X<br contenteditable="false">',false]
            ]) {
              host.innerHTML = markup;
              const br = host.querySelector('br'), parent = br.parentNode;
              const observer = new MutationObserver(() => {});
              observer.observe(parent, {childList:true});
              s.collapse(parent,0);
              if (!document.execCommand('insertText',false,'X') || host.innerHTML !== expected) return host.innerHTML;
              if (s.anchorNode !== parent.firstChild || s.anchorOffset !== 1) return 'caret';
              const removed = observer.takeRecords().some(r => Array.from(r.removedNodes).includes(br));
              if (removed !== padding) return 'removal';
              observer.disconnect();
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_text_separates_visible_blocks_in_a_live_range() {
    let mut vm = new_storage_test_vm("https://selection-blocks.test/");
    vm.eval(
        r#"
          const selected = document.createElement("div");
          selected.textContent = "some text";
          const container = document.createElement("div");
          container.append(selected, "\n    \n");
          (document.body || document.documentElement || document).appendChild(container);
          const range = document.createRange();
          range.selectNode(selected);
          const selection = getSelection();
          selection.addRange(range);
        "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    assert_eq!(vm.eval("String(selection)").unwrap(), "some text");
    vm.eval(
        r#"
          const child = selected.appendChild(document.createElement("div"));
          child.textContent = "new text";
        "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    assert_eq!(vm.eval("String(selection)").unwrap(), "some text\nnew text");
    assert_eq!(vm.eval("String(range)").unwrap(), "some textnew text");
    vm.eval("container.lastChild.data = 'following text'")
        .unwrap();
    vm.publish_layout_for_test().unwrap();
    assert_eq!(
        vm.eval("String(selection)").unwrap(),
        "some text\nnew text\n"
    );
    assert_eq!(vm.eval("String(range)").unwrap(), "some textnew text");

    vm.eval(
        r#"
          selected.innerHTML = "left<div style='display:inline'>!</div><span style='display:block'><div>middle</div></span><div hidden>hidden</div>right";
          range.selectNodeContents(selected);
        "#,
    ).unwrap();
    vm.publish_layout_for_test().unwrap();
    assert_eq!(
        vm.eval("String(selection)").unwrap(),
        "left!\nmiddle\nright"
    );
    vm.eval(
        r#"
          range.setStart(selected.children[1].firstChild.firstChild, 3);
          range.setEnd(selected.lastChild, 2);
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("String(selection)").unwrap(), "dle\nri");
    assert_eq!(vm.eval("String(range)").unwrap(), "dlehiddenri");
    vm.eval(
        r#"
          selected.innerHTML = "a <p> b </p><div style='display:contents'>c</div>d";
          range.selectNodeContents(selected);
        "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    assert_eq!(vm.eval("String(selection)").unwrap(), "a\nb\n\ncd");
}

#[test]
fn selection_text_observes_the_winning_user_select_and_preserved_spaces() {
    let mut vm = new_parsed_test_vm(
        "https://selection-cascade.test/",
        r#"<!doctype html><style>
            #a { user-select: text !important; white-space: pre }
            #b { user-select: none !important }
        </style><div id=fixture><span id=a style="user-select:none">a  b</span><span id=b style="user-select:text">x</span></div>"#,
    );
    vm.eval(
        r#"
        const fixture = document.getElementById('fixture');
        const selection = getSelection();
        function selectContentsOf(node) {
            selection.removeAllRanges();
            const range = document.createRange();
            range.selectNodeContents(node);
            selection.addRange(range);
            return String(selection);
        }
    "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    assert_eq!(vm.eval("selectContentsOf(fixture)").unwrap(), "a  b");
    assert_eq!(
        vm.eval("selectContentsOf(fixture.querySelector('#a').firstChild)")
            .unwrap(),
        "a  b"
    );
}

#[test]
fn exec_command_insert_text_keeps_spaces_in_the_edited_text_node() {
    let mut vm = new_parsed_test_vm(
        "https://insert-text-spaces.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  editor.focus();
  function check(before, offset, input, after) {
    editor.innerHTML = before;
    const text = editor.querySelector("b").firstChild;
    const sibling = editor.lastChild;
    const observer = new MutationObserver(() => {});
    observer.observe(sibling, { subtree: true, characterData: true });
    const expectedTail = text.length + (offset < text.length ? input.length : 0);
    const tail = document.createRange();
    tail.setStart(text, text.length);
    tail.collapse(true);
    selection.collapse(text, offset);
    const ok = document.execCommand("insertText", false, input);
    if (!ok || editor.innerHTML !== after || observer.takeRecords().length ||
        selection.anchorNode !== text || selection.anchorOffset !== offset + input.length ||
        !selection.isCollapsed || tail.startContainer !== text ||
        tail.startOffset !== expectedTail) {
      failures.push([before, offset, input, editor.innerHTML, selection.anchorOffset, tail.startOffset]);
    }
    observer.disconnect();
  }
  check("a<b>b</b>c", 0, " ", "a<b>&nbsp;b</b>c");
  check("<b>b</b><span>&nbsp;c</span>", 1, " ", "<b>b&nbsp;</b><span>&nbsp;c</span>");
  check("<b>b&nbsp;</b> c", 2, " ", "<b>b&nbsp;&nbsp;</b> c");
  check("<b>😀c</b>d", 2, "   ", "<b>😀&nbsp; &nbsp;c</b>d");
  check("<b>a&nbsp;&nbsp;&nbsp;&nbsp;c</b>d", 2, "x", "<b>a x&nbsp; &nbsp;c</b>d");
  check("<b style=\"white-space:pre\">b</b>c", 1, "   ", "<b style=\"white-space:pre\">b   </b>c");
  check("<b style=\"white-space:nowrap\">b&nbsp;</b>c", 2, " ", "<b style=\"white-space:nowrap\">b &nbsp;</b>c");
  editor.innerHTML = 'abc<span contenteditable="false">?</span>';
  selection.collapse(editor.firstChild, 3);
  document.execCommand("insertText", false, " ");
  editor.lastChild.remove();
  if (editor.innerHTML !== "abc&nbsp;") failures.push(editor.innerHTML);
  return JSON.stringify(failures);
})()
"#).expect("typing should preserve visible spaces at text boundaries");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_insert_text_preserves_visible_spaces_and_live_ranges() {
    let mut vm = new_storage_html_test_vm("https://exec-command-insert-visible-spaces.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement("div");
  host.contentEditable = "true";
  document.body.append(host);
  host.focus();
  const selection = getSelection();
  const payloads = [];
  host.addEventListener("input", event => payloads.push(event.data));

  host.innerHTML = "foo bar";
  const text = host.firstChild;
  const range = document.createRange();
  range.setStart(text, 5);
  range.setEnd(text, 7);
  selection.collapse(text, 4);
  document.execCommand("insertText", false, " ");
  const tracked = host.innerHTML === "foo&nbsp; bar" &&
    selection.anchorNode === text && selection.anchorOffset === 5 &&
    range.startContainer === text && range.startOffset === 6 && range.toString() === "ar";

  host.innerHTML = "foo<br>";
  selection.collapse(host, 2);
  document.execCommand("insertText", false, " ");
  const terminal = host.innerHTML === "foo&nbsp;";

  host.innerHTML = "<!--keep--><br>";
  selection.collapse(host, 0);
  document.execCommand("insertText", false, " ");
  const commented = host.innerHTML === "&nbsp;<!--keep-->";

  host.contentEditable = "plaintext-only";
  host.textContent = "";
  selection.collapse(host, 0);
  document.execCommand("insertText", false, "a  b   c");
  const multiple = host.innerHTML === "a&nbsp; b &nbsp; c";

  host.innerHTML = "<pre>ab</pre>";
  selection.collapse(host.firstChild.firstChild, 1);
  document.execCommand("insertText", false, "  ");
  const preformatted = host.innerHTML === "<pre>a  b</pre>";

  host.textContent = "ab";
  selection.collapse(host.firstChild, 1);
  document.execCommand("insertText", false, "    ");
  const interior = host.innerHTML === "a&nbsp; &nbsp; b";
  return JSON.stringify([tracked, terminal, commented, multiple, preformatted, interior, payloads]);
})()
"#,
        )
        .expect("insertText should retain visible spaces and range offsets");
    assert_eq!(
        result,
        r#"[true,true,true,true,true,true,[" "," "," ","a  b   c","  ","    "]]"#
    );
}

#[test]
fn exec_command_delete_pads_an_empty_inline_editing_host_only_on_its_own_line() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-inline-editor.test/",
        "<!doctype html><div></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [before, after, expected] of [
    ["", "", "<br>"],
    ["<br>", "<div>after</div>", "<br>"],
    ["<div>before</div>", "", "<br>"],
    ["<i style='white-space:pre'>a\n</i>", "<b hidden>b</b>", "<br>"],
    ["<!--before-->", "<br>", ""],
    ["a", "", ""],
    ["", "<b>b</b>", ""],
    ["<i contenteditable=false>x</i>", "", ""],
    ["", "<img>", ""],
  ]) {
    for (const command of ["delete", "forwardDelete"]) {
      for (const initial of ["x", "x<br>", "x\n"]) {
        box.innerHTML = before + "<em><span contenteditable></span></em>" + after;
        const editor = box.querySelector("span");
        editor.innerHTML = initial;
        if (initial.endsWith("\n")) editor.style.whiteSpace = "pre";
        if (initial === "x") {
          selection.collapse(editor.firstChild, command === "delete" ? 1 : 0);
        } else {
          selection.selectAllChildren(editor);
        }
        if (!document.execCommand(command) || editor.innerHTML !== expected
            || !selection.isCollapsed || selection.anchorNode !== editor || selection.anchorOffset !== 0)
          failures.push([before, after, command, initial, editor.innerHTML]);
        if (!document.execCommand("insertText", false, "z") || editor.innerHTML !== "z")
          failures.push(["typing", before, after, command, initial, editor.innerHTML]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_respects_inline_selection_boundaries_and_generated_placeholders() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-inline-placeholder.test/",
        "<!doctype html><style>.before:empty::before,.after:empty::after {content:'Type here'}\
         .suppressed::before {content:none}</style><p contenteditable=false><span contenteditable></span></p>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("span");
  const selection = getSelection();
  const results = [];
  for (const direction of ["delete", "forwardDelete"]) {
    for (const mode of ["boundary", "text", "before", "after", "suppressed"]) {
      editor.className = mode;
      editor.textContent = "x";
      const offset = direction === "delete" ? 1 : 0;
      if (mode === "boundary") selection.collapse(editor, offset);
      else if (mode === "text") selection.setBaseAndExtent(editor.firstChild, 0, editor.firstChild, 1);
      else selection.collapse(editor.firstChild, offset);
      document.execCommand(direction);
      results.push(editor.innerHTML);
    }
  }
  return JSON.stringify(results);
})()
"#).unwrap();
    assert_eq!(result, r#"["","","","","<br>","","","","","<br>"]"#);
}

#[test]
fn exec_command_delete_keeps_the_last_line_after_a_preserved_newline() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-delete-newline.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const mode of ["pre", "pre-wrap", "pre-line", "break-spaces"]) {
    for (const direction of ["delete", "forwardDelete", "range", "split"]) {
      editor.innerHTML = "<p><em></em></p>";
      editor.style.whiteSpace = mode;
      const line = editor.querySelector("em");
      const prefix = direction === "range" ? "a😀\r\n" : "a😀\n";
      const text = line.appendChild(document.createTextNode(prefix));
      const last = direction === "split" ? line.appendChild(document.createTextNode("x")) : text;
      if (last === text) text.appendData("x");
      const retained = document.createRange();
      retained.setStart(text, 1);
      retained.setEnd(text, 3);
      selection.collapse(last, last.length - (direction === "forwardDelete" ? 1 : 0));
      if (direction === "range") selection.extend(text, prefix.length);
      const deleted = document.execCommand(direction === "forwardDelete" ? direction : "delete");
      if (!deleted || line.firstChild !== text || text.data !== prefix
          || line.innerHTML !== prefix + "<br>" || !selection.isCollapsed
          || selection.anchorNode !== text || selection.anchorOffset !== prefix.length
          || retained.startContainer !== text || retained.toString() !== "😀")
        failures.push(["delete",mode,direction,line.innerHTML,selection.anchorNode.nodeName,selection.anchorOffset]);
      if (!document.execCommand("insertText", false, "z") || line.innerHTML !== prefix + "z"
          || retained.toString() !== "😀" || selection.anchorOffset !== prefix.length + 1)
        failures.push(["type",mode,direction,line.innerHTML]);
    }
  }
  for (const [mode, suffix] of [["normal", ""], ["pre", "<br>"], ["pre", "<b>rest</b>"], ["pre", "rest"]]) {
    editor.style.whiteSpace = mode;
    editor.innerHTML = "<p>a\nx" + suffix + "</p>";
    const line = editor.firstChild;
    selection.collapse(line.firstChild, 3);
    if (!document.execCommand("delete") || line.innerHTML !== "a\n" + suffix)
      failures.push(["unneeded break",mode,suffix,line.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_typing_replaces_lone_preformatted_newlines() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-text-placeholders.test/",
        "<!doctype html><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  const cases = [];
  for (const mode of ["pre", "pre-line", "pre-wrap", "break-spaces"]) {
    editor.innerHTML = '<div><b class="format"></b></div>';
    const block = editor.firstChild;
    block.style.whiteSpace = mode;
    const wrapper = block.firstChild;
    const placeholder = document.createTextNode(mode === "pre-wrap" ? "\r\n" : "\n");
    wrapper.appendChild(placeholder);
    selection.collapse(placeholder, 0);
    const empty = document.execCommand("insertText", false, "X")
      && block.textContent === "X" && block.firstChild === wrapper
      && selection.anchorNode === wrapper.firstChild && selection.anchorOffset === 1;

    block.textContent = "other\n";
    const meaningful = block.firstChild;
    selection.collapse(meaningful, 5);
    const keepNewline = document.execCommand("insertText", false, "X")
      && block.firstChild === meaningful && block.textContent === "otherX\n"
      && selection.anchorNode === meaningful && selection.anchorOffset === 6;
    cases.push([empty, keepNewline]);
  }
  return JSON.stringify(cases);
})()
"##,
        )
        .expect("typing should replace empty preformatted line placeholders");
    assert_eq!(result, "[[true,true],[true,true],[true,true],[true,true]]");
}

#[test]
fn exec_command_typing_resolves_the_caret_after_a_break() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-type-after-break.test/",
        "<!doctype html><style>.decorated { border-left: 1px solid } \
         .generated::after { content: 'x' }</style><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  editor.innerHTML = "<p>a<br><span><i></i></span></p>";
  const first = editor.firstChild;
  const text = first.firstChild;
  const wrapper = first.lastChild;
  selection.collapse(wrapper.firstChild, 0);
  const terminal = document.execCommand("insertText", false, "b")
    && first.innerHTML === "ab<span><i></i></span>"
    && first.lastChild === wrapper && selection.anchorNode === text && selection.anchorOffset === 2;

  editor.innerHTML = "<section>a<br><span></span><p>c</p></section>";
  const section = editor.firstChild;
  const br = section.childNodes[1];
  const nextText = section.lastChild.firstChild;
  const tracked = document.createRange();
  tracked.setStart(nextText, 1);
  tracked.collapse(true);
  selection.collapse(section, 2);
  const next = document.execCommand("insertText", false, "b")
    && br.parentNode === section && section.innerHTML === "a<br><span></span><p>bc</p>"
    && selection.anchorNode === nextText && selection.anchorOffset === 1
    && tracked.startContainer === nextText && tracked.startOffset === 2;

  const kept = [
    '<span class="decorated"></span><p>c</p>',
    '<span class="generated"></span>',
    '<span style="display:inline-block"></span>',
    '<span></span><p contenteditable="false">c</p>',
  ].every(suffix => {
    editor.innerHTML = "<section>a<br>" + suffix + "</section>";
    const block = editor.firstChild;
    selection.collapse(block, 2);
    return document.execCommand("insertText", false, "b")
      && block.innerHTML === "a<br>b" + suffix && selection.anchorOffset === 1;
  });
  return JSON.stringify([terminal, next, kept]);
})()
"##,
        )
        .expect("typing should resolve the caret after a break");
    assert_eq!(result, "[true,true,true]");
}

#[test]
fn exec_command_insert_text_uses_the_document_range_without_focus() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-text.test/",
        "<!doctype html><div id='editor' contenteditable>foo<span>ba</span><span>r</span>baz</div>",
    );

    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const range = document.createRange();
  range.setStart(editor.firstChild, 3);
  range.setEnd(editor.lastChild, 0);
  getSelection().addRange(range);

  // The command must use native ranges regardless of author overrides.
  Range.prototype.deleteContents = Range.prototype.insertNode = () => {
    throw new Error("execCommand called an author method");
  };

  const events = [];
  for (const type of ["beforeinput", "input"]) {
    editor.addEventListener(type, event => events.push(event.type + ":" + event.data));
  }
  const enabled = document.queryCommandEnabled("insertText");
  const inserted = document.execCommand("insertText", false, "a");
  const selection = getSelection();
  const afterFirstEdit = [
    editor.innerHTML, selection.anchorNode === editor.lastChild, selection.anchorOffset
  ];
  selection.setBaseAndExtent(editor.lastChild, 0, editor.lastChild, 1);
  const replacedIdenticalText = document.execCommand("insertText", false, "a");
  return [
    enabled, inserted, ...afterFirstEdit,
    replacedIdenticalText, editor.innerHTML, selection.isCollapsed, selection.anchorOffset,
    events.join(",")
  ].join("|");
})()
"##,
        )
        .expect("unfocused insertText probe should evaluate");

    assert_eq!(
        result,
        "true|true|fooabaz|true|1|true|fooabaz|true|1|input:a,input:a"
    );
}

#[test]
fn exec_command_insert_text_splits_lines_before_delivering_input_events() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-multiline-text.test/",
        "<!doctype html><div id=editor contenteditable></div><div id=other contenteditable>other</div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.getElementById("editor");
  const other = document.getElementById("other");
  const selection = document.getSelection();
  const inputs = [];
  editor.addEventListener("input", e => inputs.push([e.inputType, e.data, editor.innerHTML]));
  document.execCommand("defaultParagraphSeparator", false, "p");

  function insert(html, text, start, end = start) {
    editor.innerHTML = html;
    editor.focus();
    const node = editor.firstElementChild?.firstChild ?? editor.firstChild;
    selection.setBaseAndExtent(node, start, node, end);
    return document.execCommand("insertText", false, text);
  }

  const multiline = insert("foXbar", "abc\ndef\n\nend", 2, 3);
  const firstHTML = editor.innerHTML;
  const caret = [selection.anchorNode.data, selection.anchorOffset];
  const firstInputs = inputs.splice(0).map(([type, data]) => [type, data]);

  const afterBold = insert("<b>tail</b>", "\nnew", 4);
  const secondHTML = editor.innerHTML;
  const afterSpan = insert("<span>tail</span>", "\nnew", 4);
  const plainSpanHTML = editor.innerHTML;
  const afterStyledSpan = insert('<span style="color: red">tail</span>', "\nnew", 4);
  const styledSpanHTML = editor.innerHTML;
  inputs.length = 0;

  editor.addEventListener("input", () => {
    other.focus();
    selection.collapse(other.firstChild, 1);
  }, {once: true});
  const redirected = insert("frontback", "x\ny", 5);
  return JSON.stringify({
    multiline, firstHTML, caret, firstInputs, afterBold, secondHTML,
    afterSpan, plainSpanHTML, afterStyledSpan, styledSpanHTML, redirected, inputs,
    other: other.textContent,
  });
})()
"#,
        )
        .expect("multiline insertText should use the current editing selection");
    let result: serde_json::Value = serde_json::from_str(&result).unwrap();
    let final_html = "<p>frontx</p><p>yback</p>";
    assert_eq!(
        result,
        serde_json::json!({
            "multiline": true,
            "firstHTML": "<p>foabc</p><p>def</p><p><br></p><p>endbar</p>",
            "caret": ["endbar", 3],
            "firstInputs": [
                ["insertText", "abc"], ["insertText", null], ["insertText", "def"],
                ["insertText", null], ["insertText", null], ["insertText", "end"],
            ],
            "afterBold": true,
            "secondHTML": "<p><b>tail</b></p><p><b>new</b></p>",
            "afterSpan": true,
            "plainSpanHTML": "<p><span>tail</span></p><p>new</p>",
            "afterStyledSpan": true,
            "styledSpanHTML": "<p><span style=\"color: red\">tail</span></p><p><span style=\"color: red\">new</span></p>",
            "redirected": true,
            "inputs": [["insertText", "x", final_html], ["insertText", null, final_html],
                       ["insertText", "y", final_html]],
            "other": "other",
        })
    );
}

#[test]
fn exec_command_insert_text_rejects_selections_outside_the_editing_host() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-text.test/",
        "<!doctype html><div id='editor' contenteditable>one</div><div id='other' contenteditable>two</div>",
    );

    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const other = document.querySelector("#other");
  editor.focus();
  const selection = getSelection();
  selection.setBaseAndExtent(editor.firstChild, 1, other.firstChild, 1);
  let beforeInput = 0;
  let input = 0;
  editor.addEventListener("input", () => input++);
  other.addEventListener("input", () => input++);
  editor.addEventListener("beforeinput", () => {
    beforeInput++;
    selection.collapse(other.firstChild, 1);
  });

  const enabledOutside = document.queryCommandEnabled("insertText");
  const insertedOutside = document.execCommand("insertText", false, "!");
  selection.collapse(editor.firstChild, 1);
  const enabledInside = document.queryCommandEnabled("insertText");
  const insertedInside = document.execCommand("insertText", false, "!");
  return [
    enabledOutside, insertedOutside, enabledInside, insertedInside,
    editor.textContent, other.textContent, beforeInput, input
  ].join("|");
})()
"##,
        )
        .expect("insertText target validation probe should evaluate");

    assert_eq!(result, "false|false|true|true|o!ne|two|0|1");
}

#[test]
fn exec_command_insert_paragraph_splits_before_void_elements_without_cloning_them() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-paragraph.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  function split(html, tag, expected) {
    editor.innerHTML = html;
    editor.focus();
    const atom = editor.querySelector(tag);
    selection.collapse(atom, 0);
    if (!document.execCommand("insertParagraph") ||
        editor.innerHTML !== expected || editor.querySelector(tag) !== atom ||
        atom.hasChildNodes() || !selection.isCollapsed ||
        !atom.parentNode.contains(selection.focusNode)) {
      throw new Error(editor.innerHTML + " at " + selection.focusNode?.nodeName);
    }
  }
  split("<div><hr></div>", "hr", "<div><br></div><div><hr></div>");
  split("<h1>abc<hr></h1>", "hr", "<h1>abc</h1><h1><hr></h1>");
  split("<ol><li><hr>abc</li></ol>", "hr",
        "<ol><li><br></li><li><hr>abc</li></ol>");
  split("<div>a<img>b</div>", "img", "<div>a</div><div><img>b</div>");
  split("<h1>abc<wbr></h1>", "wbr", "<h1>abc</h1><div><wbr><br></div>");
  split("<h1><embed></h1>", "embed", "<h1><br></h1><div><embed><br></div>");
  split("<h1>a<wbr>b</h1>", "wbr", "<h1>a</h1><h1><wbr>b</h1>");
  split('<h1>a<embed type="text/plain"></h1>', "embed",
        '<h1>a</h1><h1><embed type="text/plain"></h1>');
  split('<h1>a<embed src=""></h1>', "embed", '<h1>a</h1><h1><embed src=""></h1>');
  document.execCommand("defaultParagraphSeparator", false, "p");
  split("<h2>a<embed></h2>", "embed", "<h2>a</h2><p><embed><br></p>");
})()
"#,
    )
    .expect("a paragraph break should move the original void element to the next block");
}

#[test]
fn exec_command_insert_paragraph_distinguishes_a_caret_inside_the_list_break() {
    let mut vm = new_parsed_test_vm(
        "https://list-break.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  editor.focus();
  for (const tag of ["ol", "ul"]) {
    const original = `<${tag}><li><br></li></${tag}>`;
    const split = `<${tag}><li><br></li><li><br></li></${tag}>`;
    editor.innerHTML = original;
    const br = editor.querySelector("br");
    selection.collapse(br, 0);
    if (!document.execCommand("insertParagraph") || editor.innerHTML !== split ||
        br !== editor.firstChild.lastChild.firstChild || !selection.isCollapsed ||
        selection.anchorNode !== br.parentNode || selection.anchorOffset !== 0)
      throw new Error("split before break: " + editor.innerHTML);
    if (!document.execCommand("undo") || editor.innerHTML !== original ||
        !document.execCommand("redo") || editor.innerHTML !== split)
      throw new Error("history: " + editor.innerHTML);

    editor.innerHTML = original;
    selection.collapse(editor.querySelector("li"), 0);
    if (!document.execCommand("insertParagraph") || editor.innerHTML !== "<div><br></div>")
      throw new Error("exit empty item: " + editor.innerHTML);
  }
})()
"#,
    )
    .expect("only a caret in the empty item should exit the list");
}

#[test]
fn exec_command_insert_line_break_uses_the_boundary_before_a_void_element() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-line-break.test/",
        "<!doctype html><div contenteditable>a<img>b</div>",
    );
    let result = vm
        .eval(
            r#"
        const editor = document.querySelector("div"), img = editor.querySelector("img");
        editor.focus();
        const sel = getSelection();
        sel.collapse(img, 0);
        const inserted = document.execCommand("insertLineBreak");
        [inserted, editor.innerHTML, img === editor.querySelector("img"),
         img.hasChildNodes(), sel.isCollapsed, sel.focusNode === editor, sel.focusOffset].join("|");
        "#,
        )
        .unwrap();
    assert_eq!(result, "true|a<br><img>b|true|false|true|true|2");
}

#[test]
fn exec_command_insert_text_places_the_caret_outside_html_void_elements() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-text.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
(() => {
  const editor = document.querySelector("div");
  function insert(html, tag, expected, text, offset) {
    editor.innerHTML = html;
    editor.focus();
    const target = editor.querySelector(tag);
    const selection = getSelection();
    selection.collapse(target, 0);
    if (!document.execCommand("insertText", false, "X") ||
        editor.innerHTML !== expected || (tag !== "span" && target.hasChildNodes()) ||
        !selection.isCollapsed || selection.anchorNode?.data !== text ||
        selection.anchorOffset !== offset) {
      throw new Error(editor.innerHTML + " at " + selection.anchorNode?.data +
                      ":" + selection.anchorOffset);
    }
  }
  insert("<p><br></p>", "br", "<p>X</p>", "X", 1);
  insert("<img>after", "img", "X<img>after", "X", 1);
  insert("<span>abc</span><input>", "input", "<span>abcX</span><input>", "abcX", 4);
  insert("<span>abc</span><hr>", "hr", "<span>abc</span>X<hr>", "X", 1);
  insert('<span contenteditable="false">old</span><wbr>', "wbr",
         '<span contenteditable="false">old</span>X<wbr>', "X", 1);
  insert("<span></span>", "span", "<span>X</span>", "X", 1);
})()
"#,
    )
    .expect("typing at a void element should stay inside the editing host");
}

#[test]
fn exec_command_insert_text_resolves_whitespace_before_void_elements() {
    let mut vm = new_parsed_test_vm(
        "https://typing.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  for (const tag of ["br", "wbr", "embed", "input", "img", "hr"]) {
    host.innerHTML = "<b>😀</b><span></span>\n\t<" + tag + ">";
    const [bold, empty, spaces, target] = host.childNodes;
    const text = bold.firstChild;
    const tracked = document.createRange();
    tracked.selectNodeContents(spaces);
    selection.collapse(target, 0);
    if (!document.execCommand("insertText", false, "Z") ||
        !selection.isCollapsed || target.hasChildNodes() ||
        empty.previousSibling !== bold || empty.nextSibling !== spaces ||
        tracked.startContainer !== spaces || tracked.endContainer !== spaces)
      return tag + " nodes: " + host.innerHTML;
    if (tag === "br" || tag === "wbr" || tag === "embed") {
      if (text.data !== "😀Z" || selection.anchorNode !== text ||
          selection.anchorOffset !== 3 || tracked.toString() !== (tag === "br" ? "" : "\n\t"))
        return tag + " end: " + host.innerHTML;
    } else {
      const prefix = tag === "hr" ? "" : "\u00a0";
      if (spaces.data !== prefix + "Z" || text.data !== "😀" ||
          selection.anchorNode !== spaces || selection.anchorOffset !== prefix.length + 1 ||
          tracked.toString() !== prefix) return tag + " separator: " + host.innerHTML;
    }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insert_text_respects_inline_boundaries_before_void_elements() {
    let mut vm = new_parsed_test_vm(
        "https://typing.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const sel = getSelection();
  host.focus();
  function insert(before, tag, after = "") {
    host.innerHTML = before + "<" + tag + ">" + after;
    const node = host.querySelector(tag);
    sel.collapse(node, 0);
    if (!document.execCommand("insertText", false, "X") || node.hasChildNodes())
      throw new Error(tag + " insertion failed");
    return host.innerHTML;
  }
  for (const tag of ["img", "wbr", "embed"]) {
    const empty = "<span><b></b></span>";
    if (insert(empty, tag) !== "X" + empty + "<" + tag + ">") return tag;
  }
  for (const attr of ['style="display:block"', 'style="padding:2px"', 'contenteditable="false"']) {
    const prefix = "a<span " + attr + "></span>";
    if (insert(prefix, "img") !== prefix + "X<img>") return attr + " " + host.innerHTML;
  }
  for (const whiteSpace of ["pre", "pre-line", "pre-wrap"]) {
    host.style.whiteSpace = whiteSpace;
    if (insert("a<b></b>\n", "wbr") !== "a<b></b>\nX<wbr>") return whiteSpace;
  }
  host.style.whiteSpace = "";
  if (insert("a<span></span>\n", "wbr", "b") !== "a<span></span>&nbsp;X<wbr>b")
    return "separator: " + host.innerHTML;
  if (insert("a\n", "embed") !== "aX<embed>") return "marker: " + host.innerHTML;
  if (insert("<span></span>\n", "img") !== "X<span></span><img>") return "start: " + host.innerHTML;
  if (insert("a&nbsp;", "br") !== "a X<br>") return "nbsp: " + host.innerHTML;
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insert_text_preserves_inline_formatting_at_text_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-text.test/",
        "<!doctype html><div contenteditable></div>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  editor.focus();
  function replace(html, select) {
    editor.innerHTML = html;
    const range = document.createRange();
    select(range);
    const selection = getSelection();
    selection.removeAllRanges();
    selection.addRange(range);
    const inserted = document.execCommand("insertText", false, "X");
    return [inserted, editor.innerHTML].join(":");
  }

  return [
    replace("abc<b><i>def</i></b>ghi", range => {
      range.selectNode(editor.querySelector("b"));
    }),
    replace("abc<s></s><b><i>def</i></b>ghi", range => {
      range.setStart(editor.firstChild, 3);
      range.setEnd(editor.querySelector("i").firstChild, 2);
    }),
    replace("abc<b><i><img>def</i></b>ghi", range => {
      range.selectNode(editor.querySelector("b"));
    }),
  ].join("|");
})()
"#,
        )
        .expect("insertText inline formatting probe should evaluate");

    assert_eq!(
        result,
        "true:abc<b><i>X</i></b>ghi|true:abc<s></s><b><i>Xf</i></b>ghi|true:abcXghi"
    );
}

#[test]
fn exec_command_inline_fonts_preserve_selection_and_typing_style() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-inline-fonts.test/",
        "<!doctype html><div contenteditable><b>foo<i>bar</i>baz</b></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const events = [];
  editor.addEventListener("input", event => events.push([event.inputType, event.data, event.isTrusted]));
  const innerText = editor.querySelector("i").firstChild;
  selection.setBaseAndExtent(innerText, 3, innerText, 1);
  const range = selection.getRangeAt(0);
  const before = document.queryCommandState("bold") && document.queryCommandState("italic");
  const removed = document.execCommand("bold");
  const rangePreserved = selection.getRangeAt(0) === range && selection.direction === "backward";
  const unbolded = selection.toString() === "ar" && !document.queryCommandState("bold") &&
    document.queryCommandState("italic") && editor.textContent === "foobarbaz";
  const event = events.length === 1 && JSON.stringify(events[0]) === '["formatBold",null,true]';

  editor.textContent = "abcd";
  selection.setBaseAndExtent(editor.firstChild, 1, editor, 1);
  const applied = document.execCommand("bold") && selection.toString() === "bcd" &&
    editor.innerHTML === "a<b>bcd</b>" && document.queryCommandState("bold");
  selection.selectAllChildren(editor);
  const mixed = document.queryCommandIndeterm("bold") && !document.queryCommandState("bold");
  const stacked = document.execCommand("bold") && document.execCommand("italic") &&
    editor.innerHTML === "<b><i>abcd</i></b>";

  editor.textContent = "foo";
  selection.collapse(editor.firstChild, 3);
  document.execCommand("styleWithCSS", false, "true");
  const eventCount = events.length;
  const pending = document.execCommand("italic") && document.queryCommandState("italic") &&
    editor.innerHTML === "foo" && events.length === eventCount;
  const typed = document.execCommand("insertParagraph") && document.queryCommandState("italic") &&
    document.execCommand("insertText", false, "x") &&
    selection.anchorNode.data === "x" &&
    getComputedStyle(selection.anchorNode.parentElement).fontStyle === "italic";
  selection.collapse(editor.firstChild, 0);
  const cleared = !document.queryCommandState("italic");
  return [before, removed, rangePreserved, unbolded, event, applied, mixed, stacked, pending, typed, cleared].join("|");
})()
"#,
        )
        .expect("inline editing command probe should evaluate");
    assert_eq!(
        result,
        "true|true|true|true|true|true|true|true|true|true|true"
    );
}

#[test]
fn exec_command_font_toggles_split_typed_text_at_inline_breaks() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-typing-font.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  function type(html, toggle, expected, other) {
    editor.innerHTML = html;
    const text = editor.querySelector(toggle === "italic" ? "i" : "b").firstChild;
    const start = text.nodeType === 3 ? text : text.firstChild;
    const retained = document.createRange();
    retained.setStart(start, 0);
    retained.setEnd(start, 1);
    selection.collapse(start, 2);
    const changed = document.execCommand(toggle) && (!other || document.execCommand(other));
    const typed = document.execCommand("insertText", false, "x");
    if (!changed || !typed || editor.innerHTML !== expected || !selection.isCollapsed ||
        selection.anchorNode.data !== "x" || selection.anchorOffset !== 1 ||
        document.queryCommandState(toggle) || retained.toString() !== "a" ||
        retained.startContainer !== start || retained.endContainer !== start) {
      failures.push([html, toggle, editor.innerHTML, selection.anchorOffset, retained.toString()]);
    }
  }
  type("<b>ab<br></b>", "bold", "<b>ab</b>x");
  type("<i><b>ab</b><br></i>", "bold", "<i><b>ab</b>x<br></i>");
  type("<b><i>ab</i><br></b>", "italic", "<b><i>ab</i>x<br></b>");
  type("<b><i>ab<br></i><br></b>", "bold", "<b><i>ab</i></b><i>x<br></i><b><br></b>");
  type("<i>abc</i>", "italic", "<i>ab</i>x<i>c</i>");
  type("<b>ab</b>c", "bold", "<b>ab</b><i>x</i>c", "italic");
  type("<i>ab<br id=marker></i>", "italic", '<i>ab</i>x<i><br id="marker"></i>');
  type("<b>ab<br>cd</b>", "bold", "<b>ab</b>x<br><b>cd</b>");
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("typing after a font toggle should evaluate");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_font_toggles_respect_selection_edges_and_existing_semantics() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-wrappers.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const css = value => document.execCommand("styleWithCSS", false, value);
  const apply = name => document.execCommand(name);
  const select = (node, from, to) => selection.setBaseAndExtent(node, from, node, to);

  editor.innerHTML = "foo<strong>bar</strong>baz";
  const strong = editor.querySelector("strong");
  select(editor.lastChild, 0, 3);
  const separate = apply("bold") && strong === editor.querySelector("strong") &&
    editor.innerHTML === "foo<strong>bar</strong><b>baz</b>";

  css("true");
  editor.innerHTML = '<span style="font-weight:100">foobarbaz</span>';
  const light = editor.firstChild;
  select(light.firstChild, 3, 6);
  const retained = apply("bold") && editor.firstChild === light && editor.children.length === 1 &&
    light.style.fontWeight === "100" && light.firstElementChild.style.fontWeight === "bold" &&
    selection.toString() === "bar";

  editor.innerHTML = "fo<b>bar</b>ba";
  selection.setBaseAndExtent(editor.firstChild, 1, editor.lastChild, 1);
  const joined = apply("bold") && editor.children.length === 1 &&
    editor.firstElementChild.style.fontWeight === "bold" &&
    editor.firstElementChild.textContent === "obarb";

  editor.innerHTML = '<span style="font-weight:700">foo</span>bar';
  const authored = editor.firstChild;
  select(editor.lastChild, 0, 3);
  const reused = apply("bold") && editor.firstChild === authored &&
    editor.children.length === 1 && authored.textContent === "foobar";

  editor.innerHTML = "foo<cite>bar</cite>baz";
  const citation = editor.querySelector("cite");
  select(citation.firstChild, 0, 3);
  const normalized = apply("italic") && citation.parentNode === editor && editor.children.length === 1 &&
    citation.firstElementChild.style.fontStyle === "normal" && !document.queryCommandState("italic");

  editor.innerHTML = "fo<cite>bar</cite>ba";
  const inlineCitation = editor.querySelector("cite");
  selection.setBaseAndExtent(editor.firstChild, 1, editor.lastChild, 1);
  const combined = apply("italic") && editor.children.length === 1 &&
    inlineCitation.parentNode === editor.firstElementChild && selection.toString() === "obarb" &&
    editor.firstElementChild.style.fontStyle === "italic";

  editor.innerHTML = "foo<cite>bar</cite>baz";
  const firstCitation = editor.querySelector("cite");
  select(editor, 1, 3);
  const firstRetained = apply("italic") && firstCitation.parentNode === editor &&
    editor.lastElementChild.style.fontStyle === "italic" && selection.toString() === "barbaz";

  css("false");
  editor.innerHTML = "abc<i>def</i>ghi";
  selection.setBaseAndExtent(editor, 1, editor, 2);
  const entireElement = apply("bold") && editor.innerHTML === "abc<b><i>def</i></b>ghi";
  editor.innerHTML = "abc<i>def</i>ghi";
  select(editor.querySelector("i").firstChild, 0, 3);
  const contents = apply("bold") && editor.innerHTML === "abc<i><b>def</b></i>ghi";
  return JSON.stringify({separate, retained, joined, reused, normalized, combined, firstRetained,
    entireElement, contents});
})()
"#,
        )
        .expect("font wrapper probe should evaluate");
    assert_eq!(
        result,
        r#"{"separate":true,"retained":true,"joined":true,"reused":true,"normalized":true,"combined":true,"firstRetained":true,"entireElement":true,"contents":true}"#
    );
}

#[test]
fn exec_command_unwrap_preserves_ranges_in_the_wrapper_and_its_descendants() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-unwrap.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, open, close] of [
    ["bold", "<b>", "</b>"],
    ["italic", "<i>", "</i>"],
    ["underline", "<u>", "</u>"],
    ["strikeThrough", "<strike>", "</strike>"],
    ["unlink", '<a href="test">', "</a>"],
    ["removeFormat", "<b>", "</b>"],
  ]) {
    box.innerHTML = "x"+open+"ab<span>cd</span>ef"+close+"y";
    const source = box.children[0], left = source.firstChild, right = source.lastChild;
    const nested = source.querySelector("span").firstChild;
    const content = document.createRange(), inner = document.createRange();
    const middle = document.createRange(), outside = document.createRange();
    content.selectNodeContents(source);
    inner.setStart(left, 1);
    inner.setEnd(right, 1);
    middle.setStart(nested, 0);
    middle.setEnd(nested, 1);
    outside.selectNodeContents(box.lastChild);
    selection.setBaseAndExtent(right, 2, left, 0);
    const range = selection.getRangeAt(0);
    if (!document.execCommand(command) || source.parentNode ||
        selection.direction !== "backward" || selection.getRangeAt(0) !== range ||
        selection.toString() !== "abcdef" ||
        content.startContainer !== box || content.startOffset !== 1 ||
        content.endContainer !== box || content.endOffset !== 4 || content.toString() !== "abcdef" ||
        inner.startContainer !== left || inner.endContainer !== right || inner.toString() !== "bcde" ||
        middle.startContainer !== nested || middle.toString() !== "c" || outside.toString() !== "y")
      failures.push([command, box.innerHTML, selection.toString(), content.toString(),
                     inner.toString(), middle.toString(), outside.toString()]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("removing an editing wrapper should preserve live ranges");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_partial_font_removal_keeps_containers_and_formats_their_other_runs() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-container.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, tag, property, inner] of [
    ["bold", "b", "font-weight", "i"],
    ["italic", "i", "font-style", "b"]
  ]) {
    for (const css of [true, false]) {
      document.execCommand("styleWithCSS", false, String(css));
      const tagText = text => "<"+tag+">"+text+"</"+tag+">";
      const other = "<"+inner+">def</"+inner+">";
      const wrap = text => css ? '<span style="'+property+': '+command+';">'+text+'</span>' : tagText(text);
      const paragraphs = "<p>abc</p><p>def</p><p>ghi</p>";
      for (const [input, select, expected, selected, rendered = selected] of [
        [tagText(paragraphs), n => [n,2,n,0],
         "<p>abc</p><p>def</p><p>"+wrap("ghi")+"</p>", "abcdef", "abc\n\ndef\n\n"],
        [tagText("<p>abc"+other+"</p><p>ghi</p>"), n => [n.firstChild,2,n.firstChild.firstChild,3],
         "<p>"+wrap("abc")+other+"</p><p>"+wrap("ghi")+"</p>", "def"],
        ['<p style="'+property+': '+command+'">abcdefghi</p>', n => [n.firstChild,6,n.firstChild,3],
         "<p>"+wrap("abc")+"def"+wrap("ghi")+"</p>", "def"],
        ['<span style="'+property+': normal">'+tagText("def")+"</span>",
         n => [n.firstChild,1,n.firstChild,0], "def", "def"],
        ['<span style="'+property+': normal !important">'+tagText("def")+"</span>",
         n => [n.firstChild,1,n.firstChild,0],
         '<span style="'+property+': normal !important">def</span>', "def"],
        [tagText('abc<span style="'+property+': normal">'+tagText("def")+"</span>ghi"),
         n => [n.firstElementChild.firstChild.firstChild,3,n.firstElementChild.firstChild.firstChild,0],
         wrap("abc")+"def"+wrap("ghi"), "def"],
        [tagText('<span style="'+property+': normal">abc'+tagText("def")+'ghi</span>'),
         n => [n.firstChild.children[0].firstChild,3,n.firstChild.children[0].firstChild,0],
         tagText('<span style="'+property+': normal">abcdefghi</span>'), "def"],
        ['<'+tag+' id="keep">abcdefghi</'+tag+'>', n => [n.firstChild,6,n.firstChild,3],
         '<span id="keep">'+wrap("abc")+"def"+wrap("ghi")+"</span>", "def"],
      ]) {
        box.innerHTML = input;
        const original = box.innerHTML, last = box.querySelector("p:last-child");
        selection.setBaseAndExtent(...select(box.firstChild));
        const active = selection.getRangeAt(0);
        const changed = document.queryCommandState(command) && document.execCommand(command);
        const actual = box.innerHTML;
        if (!changed || actual !== expected || (last && last !== box.querySelector("p:last-child")) ||
            selection.getRangeAt(0) !== active || selection.direction !== "backward" ||
            active.toString() !== selected || selection.toString() !== rendered ||
            document.queryCommandState(command) ||
            !document.execCommand("undo") || box.innerHTML !== original ||
            !document.execCommand("redo") || box.innerHTML !== actual)
          failures.push([command, css, input, actual, selection.toString()]);
      }
      box.style.setProperty(property, command);
      box.innerHTML = '<span style="'+property+': normal">'+tagText("abc")+'</span>';
      const reset = box.firstChild;
      selection.selectAllChildren(reset.firstChild);
      if (!document.execCommand(command) || box.firstChild !== reset || reset.innerHTML !== "abc" ||
          document.queryCommandState(command))
        failures.push([command, css, "inherited", box.innerHTML]);
      box.style.removeProperty(property);
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("pushing formatting into the unselected runs should evaluate");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_font_size_inherits_through_a_legacy_size_override() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-inherited-font-size.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  box.focus();
  for (const css of [false, true]) {
    document.execCommand("styleWithCSS", false, String(css));
    const wrap = text => css
      ? '<span style="font-size: x-small;">' + text + '</span>'
      : '<font size="1">' + text + '</font>';
    for (const backward of [false, true]) {
      box.innerHTML = '<font size="4">foo<font size="1">bar</font>baz</font>';
      const outer = box.firstChild, text = outer.firstElementChild.firstChild;
      const before = box.innerHTML;
      const small = getComputedStyle(text.parentElement).fontSize;
      selection.setBaseAndExtent(text, backward ? 2 : 1, text, backward ? 1 : 2);
      const range = selection.getRangeAt(0);
      const changed = document.execCommand("fontSize", false, "4");
      const after = box.innerHTML;
      if (!changed || box.firstChild !== outer ||
          outer.innerHTML !== "foo" + wrap("b") + "a" + wrap("r") + "baz" ||
          getComputedStyle(outer.firstElementChild).fontSize !== small ||
          getComputedStyle(outer.lastElementChild).fontSize !== small ||
          selection.getRangeAt(0) !== range || selection.toString() !== "a" ||
          selection.direction !== (backward ? "backward" : "forward") ||
          document.queryCommandValue("fontSize") !== "4" ||
          !document.execCommand("undo") || box.innerHTML !== before ||
          !document.execCommand("redo") || box.innerHTML !== after) {
        failures.push([css, backward, after, box.innerHTML]);
      }
    }
    box.innerHTML = '<p><font size="5" color="red">abc</font></p>';
    const font = box.querySelector("font");
    selection.selectAllChildren(font);
    if (!document.execCommand("fontSize", false, "3") || box.querySelector("font") !== font ||
        font.hasAttribute("size") || font.color !== "red" || selection.toString() !== "abc" ||
        document.queryCommandValue("fontSize") !== "3") {
      failures.push([css, "color", box.innerHTML]);
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("restore the parent font size");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_font_size_restores_inheritance_across_nested_size_runs() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-nested-font-size.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  box.focus();
  for (const css of [false, true]) {
    document.execCommand("styleWithCSS", false, String(css));
    const large = text => css
      ? '<span style="font-size: xx-large;">' + text + '</span>'
      : '<font size="6">' + text + '</font>';
    for (const backward of [false, true]) {
      box.innerHTML = '<font size="6">foo <span style="font-size: 2em">bar</span> baz</font>';
      const text = box.firstChild.firstElementChild.firstChild;
      const before = box.innerHTML;
      selection.setBaseAndExtent(text, backward ? 2 : 1, text, backward ? 1 : 2);
      const range = selection.getRangeAt(0);
      const applied = document.execCommand("fontSize", false, "3");
      const after = box.innerHTML;
      if (!applied || after !== large("foo ") + '<span style="font-size: 2em">b</span>a' +
              '<span style="font-size: 2em">r</span>' + large(" baz") ||
          selection.getRangeAt(0) !== range || selection.toString() !== "a" ||
          selection.direction !== (backward ? "backward" : "forward") ||
          document.queryCommandValue("fontSize") !== "3" ||
          !document.execCommand("undo") || box.innerHTML !== before ||
          !document.execCommand("redo") || box.innerHTML !== after)
        failures.push([css, backward, after, box.innerHTML]);
    }

    box.innerHTML = '<font size="6"><i style="font-size:50%">left</i><span style="font-size:2em">abc</span></font>';
    const side = box.querySelector("i");
    const previousSize = getComputedStyle(side).fontSize;
    const text = side.nextSibling.firstChild;
    selection.setBaseAndExtent(text, 1, text, 2);
    if (!document.execCommand("fontSize", false, "3") ||
        !side.isConnected || getComputedStyle(side).fontSize !== previousSize ||
        selection.toString() !== "b" || document.queryCommandValue("fontSize") !== "3")
      failures.push([css, "untouched relative size", box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#).expect("reset nested font sizes");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_font_size_restores_the_inherited_size_without_wrapping_the_selection() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-size.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const css of [true, false]) {
    document.execCommand("styleWithCSS", false, String(css));
    for (const size of ["xx-small", "large", "2em"]) {
      const wrap = text => css || size !== "large"
        ? '<span style="font-size: ' + size + ';">' + text + '</span>'
        : '<font size="4">' + text + '</font>';
      for (const backward of [false, true]) {
        box.innerHTML = '<p id="keep" style="font-size:' + size + '">foobarbaz</p>';
        const paragraph = box.firstChild, text = paragraph.firstChild, original = box.innerHTML;
        const previous = getComputedStyle(paragraph).fontSize;
        selection.setBaseAndExtent(text, backward ? 6 : 3, text, backward ? 3 : 6);
        const range = selection.getRangeAt(0);
        const changed = document.execCommand("fontSize", false, "3");
        const actual = box.innerHTML;
        if (!changed || paragraph !== box.firstChild ||
            actual !== '<p id="keep">' + wrap("foo") + 'bar' + wrap("baz") + '</p>' ||
            getComputedStyle(paragraph.firstElementChild).fontSize !== previous ||
            getComputedStyle(paragraph.lastElementChild).fontSize !== previous ||
            selection.getRangeAt(0) !== range || selection.toString() !== "bar" ||
            selection.direction !== (backward ? "backward" : "forward") ||
            document.queryCommandValue("fontSize") !== "3" ||
            !document.execCommand("undo") || box.innerHTML !== original ||
            !document.execCommand("redo") || box.innerHTML !== actual)
          failures.push([css, size, backward, actual]);
      }
    }
    box.innerHTML = '<div style="font-size:2em"><i style="font-size:50%">foo</i>bar<b style="font-size:12px">baz</b></div>';
    const block = box.firstChild, relative = block.firstChild, fixed = block.lastChild;
    const before = getComputedStyle(relative).fontSize;
    selection.setBaseAndExtent(relative.nextSibling, 0, relative.nextSibling, 3);
    if (!document.execCommand("fontSize", false, "3") || block.style.fontSize ||
        relative.parentNode.style.fontSize !== "2em" || getComputedStyle(relative).fontSize !== before ||
        fixed.parentNode !== block || selection.toString() !== "bar")
      failures.push([css, "relative child", box.innerHTML]);
    for (const [source, target] of [["large", "5"], ["large !important", "3"]]) {
      box.innerHTML = '<p style="font-size:' + source + '">foobarbaz</p>';
      const p = box.firstChild, text = p.firstChild;
      selection.setBaseAndExtent(text, 3, text, 6);
      if (!document.execCommand("fontSize", false, target) ||
          p.style.fontSize !== "large" || selection.toString() !== "bar" ||
          document.queryCommandValue("fontSize") !== target)
        failures.push([css, source, target, box.innerHTML]);
    }
  }
  return JSON.stringify(failures);
})()
"#).expect("restore inherited font size");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_mixed_font_runs_distinguish_active_and_requested_values() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-mixed-fonts.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, tag, property, inactive, active, exact] of [
    ["bold", "b", "font-weight", "500", "600", "700"],
    ["italic", "i", "font-style", "normal", "oblique", "italic"]
  ]) {
    const span = (value, text) => '<span style="'+property+':'+value+'">'+text+'</span>';
    for (const css of [false, true]) {
      document.execCommand("styleWithCSS", false, String(css));
      const wrap = text => css ? '<span style="'+property+': '+command+';">'+text+'</span>'
                               : '<'+tag+'>'+text+'</'+tag+'>';
      for (const value of [active, exact]) {
        box.innerHTML = span(inactive, "ab") + span(value, "cd");
        const original = box.innerHTML;
        selection.setBaseAndExtent(box.lastChild.firstChild, 1, box.firstChild.firstChild, 1);
        const range = selection.getRangeAt(0);
        const mixed = !document.queryCommandState(command) && document.queryCommandIndeterm(command);
        const changed = document.execCommand(command);
        const expected = span(inactive, "a"+wrap("b")) + span(value, (value === exact ? "c" : wrap("c"))+"d");
        const result = box.innerHTML;
        if (!mixed || !changed || result !== expected || !document.queryCommandState(command) ||
            document.queryCommandIndeterm(command) || selection.getRangeAt(0) !== range ||
            selection.direction !== "backward" || selection.toString() !== "bc" ||
            !document.execCommand("undo") || box.innerHTML !== original ||
            !document.execCommand("redo") || box.innerHTML !== result)
          failures.push([command, css, value, result]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("applying a style across mixed font runs should evaluate");
    assert_eq!(result, "[]");
}

#[test]
fn inline_font_toggles_leave_hidden_text_intact_and_stop_at_the_last_visible_leaf() {
    let mut vm = new_parsed_test_vm(
        "https://editing-hidden-text.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector('div');
  const s = getSelection();
  const bold = () => document.execCommand('bold');
  for (const offset of [1, 3]) {
    box.innerHTML = '<meta style="font-weight:bold">bar';
    const meta = box.firstChild;
    const text = meta.appendChild(document.createTextNode('foo'));
    box.focus();
    s.setBaseAndExtent(text, offset, box.lastChild, 1);
    if (!bold() || box.innerHTML !== '<meta><b>b</b>ar' ||
        meta.firstChild !== text || text.data !== 'foo' || meta.childNodes.length !== 1)
      return [offset, box.innerHTML, text.data].join('/');
    if (!document.execCommand('undo') || meta.style.fontWeight !== 'bold' ||
        !document.execCommand('redo') || box.innerHTML !== '<meta><b>b</b>ar')
      return 'history ' + box.innerHTML;
  }

  box.innerHTML = 'ab<span style="display:none;font-weight:bold;color:red">cd</span>ef';
  const hidden = box.querySelector('span');
  const text = hidden.firstChild;
  s.setBaseAndExtent(box.firstChild, 1, text, 1);
  if (!bold() || hidden.style.fontWeight !== 'bold' || text.data !== 'cd')
    return 'trailing ' + box.innerHTML;
  s.setBaseAndExtent(box.lastChild, 1, box.firstChild, 0);
  if (!bold() || hidden.style.fontWeight || hidden.style.color !== 'red' ||
      hidden.style.display !== 'none' || hidden.firstChild !== text)
    return 'interior ' + box.innerHTML;
  return 'ok';
})()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn inline_command_queries_read_formattable_text_without_a_shared_editing_host() {
    let mut vm = new_parsed_test_vm(
        "https://editing-query.test/",
        r#"<!doctype html><div contenteditable style="font-family: serif"></div>"#,
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  for (const backward of [false, true]) {
    const select = (a, i, b, j) => backward
      ? selection.setBaseAndExtent(b, j, a, i)
      : selection.setBaseAndExtent(a, i, b, j);
    box.innerHTML = '<span contenteditable="false">fo<b>o<span contenteditable="true">bar</span>b</b>az</span>';
    const locked = box.firstChild;
    select(locked.firstChild, 2, locked.lastChild, 0);
    const original = box.innerHTML;
    if (!document.queryCommandState("bold") || document.queryCommandIndeterm("bold") ||
        document.queryCommandEnabled("bold") || document.execCommand("bold") ||
        box.innerHTML !== original || !document.queryCommandState("bold"))
      return "nested editor";

    box.innerHTML = 'foo<tt contenteditable="false">bar</tt>baz';
    select(box.firstElementChild.firstChild, 2, box.lastChild, 1);
    if (document.queryCommandValue("fontName") !== "serif" ||
        document.queryCommandIndeterm("fontName") || document.queryCommandEnabled("fontName") ||
        document.execCommand("fontName", false, "sans-serif"))
      return "protected start";

    box.innerHTML = '<i contenteditable="false">a</i><b>b</b>c';
    select(box.firstChild.firstChild, 0, box.lastChild, 1);
    if (!document.queryCommandIndeterm("bold") || document.queryCommandState("bold") ||
        document.queryCommandIndeterm("italic") || document.queryCommandState("italic"))
      return "mixed selection";
  }
  return "ok";
})()
"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_font_removal_preserves_protected_children_and_edits_nested_rich_text() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-removal.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, tag] of [["bold", "b"], ["italic", "i"]]) {
    const wrap = text => "<" + tag + ">" + text + "</" + tag + ">";
    for (const css of [false, true]) {
      document.execCommand("styleWithCSS", false, String(css));
      for (const [child, expected] of [
        [wrap("e"), wrap("e")],
        ['<span contenteditable="">' + wrap("e") + '</span>', '<span contenteditable="">e</span>'],
        ['<span contenteditable="plaintext-only">' + wrap("e") + '</span>',
         '<span contenteditable="plaintext-only">' + wrap("e") + '</span>']
      ]) {
        const protect = text => '<span contenteditable="false">' + text + '</span>';
        editor.innerHTML = "abc" + wrap("d" + protect(child) + "f") + "ghi";
        const before = editor.innerHTML;
        const source = editor.firstElementChild;
        const locked = source.firstElementChild;
        const retained = locked.firstChild;
        const live = document.createRange();
        live.selectNodeContents(locked.querySelector(tag).firstChild);
        selection.setBaseAndExtent(source.lastChild, 1, source.firstChild, 0);
        const range = selection.getRangeAt(0);
        const after = "abcd" + protect(expected) + "fghi";
        if (!document.execCommand(command) || editor.innerHTML !== after ||
            editor.firstElementChild !== locked || locked.firstChild !== retained ||
            selection.getRangeAt(0) !== range || selection.direction !== "backward" ||
            selection.toString() !== "def" || live.toString() !== "e" ||
            document.queryCommandState(command)) {
          failures.push([command, css, child, editor.innerHTML, selection.toString(), live.toString()]);
        }
        if (!document.execCommand("undo") || editor.innerHTML !== before ||
            !document.execCommand("redo") || editor.innerHTML !== after)
          failures.push([command, css, child, "history", editor.innerHTML]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_font_toggles_apply_inside_stylesheet_resets() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-resets.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div"), selection = getSelection();
  const sheet = document.createElement("style");
  sheet.textContent = ".plain {font-weight: normal; font-style: normal} .fixed b {font-weight: normal}";
  document.head.append(sheet);
  const failures = [];
  for (const [command, tag, property, value] of [
    ["bold", "b", "font-weight", "bold"], ["italic", "i", "font-style", "italic"],
  ]) {
    const legacy = s => "<" + tag + ">" + s + "</" + tag + ">";
    const styled = s => '<span style="' + property + ': ' + value + ';">' + s + '</span>';
    const plain = s => '<span class="plain">' + s + '</span>';
    for (const css of [false, true]) {
      document.execCommand("styleWithCSS", false, String(css));
      const wrap = css ? styled : legacy;
      for (const outer of [legacy, styled]) {
        box.innerHTML = outer(plain("word"));
        const before = box.innerHTML, reset = box.querySelector(".plain");
        const text = reset.firstChild, live = document.createRange();
        live.selectNodeContents(text);
        selection.setBaseAndExtent(text, 4, text, 0);
        const range = selection.getRangeAt(0);
        if (document.queryCommandState(command) || !document.execCommand(command) ||
            box.innerHTML !== plain(wrap("word")) || box.firstChild !== reset ||
            !document.queryCommandState(command) || selection.getRangeAt(0) !== range ||
            selection.direction !== "backward" || selection.toString() !== "word" ||
            live.toString() !== "word" || live.startContainer !== text) {
          failures.push([command, css, before, box.innerHTML, selection.toString(), live.toString()]);
        }
        const after = box.innerHTML;
        if (!document.execCommand("undo") || box.innerHTML !== before ||
            !document.execCommand("redo") || box.innerHTML !== after)
          failures.push([command, css, "history"]);
      }

      box.innerHTML = "A" + plain("mid") + "Z";
      selection.setBaseAndExtent(box.firstChild, 0, box.lastChild, 1);
      if (!document.execCommand(command) || box.innerHTML !== wrap("A" + plain(wrap("mid")) + "Z") ||
          !document.queryCommandState(command) || selection.toString() !== "AmidZ")
        failures.push([command, css, "mixed", box.innerHTML]);

      box.innerHTML = legacy(plain("abc"));
      const text = box.querySelector(".plain").firstChild;
      selection.setBaseAndExtent(text, 1, text, 2);
      if (!document.execCommand(command) || box.innerHTML !== legacy(plain("a" + wrap("b") + "c")))
        failures.push([command, css, "partial", box.innerHTML]);

      box.innerHTML = legacy(plain("abc"));
      const source = box.firstChild;
      source.id = "author";
      selection.selectAllChildren(box.querySelector(".plain"));
      if (!document.execCommand(command) || box.firstChild !== source ||
          source.id !== "author" || !document.queryCommandState(command))
        failures.push([command, css, "author", box.innerHTML]);
    }
  }
  document.execCommand("styleWithCSS", false, "false");
  box.innerHTML = 'a<span class="plain fixed">b</span>c';
  selection.setBaseAndExtent(box.firstChild, 0, box.lastChild, 1);
  if (!document.execCommand("bold") || !document.queryCommandState("bold") ||
      selection.toString() !== "abc") failures.push(["overridden tag", box.innerHTML]);
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_split_font_runs_follow_the_current_styling_mode() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-split-fonts.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, tag, property, value, alias, other] of [
    ["bold", "b", "font-weight", "700", "strong", "800"],
    ["italic", "i", "font-style", "italic", "em", "oblique"]
  ]) {
    const legacy = text => "<"+tag+">"+text+"</"+tag+">";
    const css = text => '<span style="'+property+': '+command+';">'+text+'</span>';
    const span = (text, v) => '<span style="'+property+':'+v+'">'+text+'</span>';
    const semantic = text => "<"+alias+">"+text+"</"+alias+">";
    for (const [mode, input, output] of [
      [true, legacy, css],
      [false, text => span(text, value), legacy],
      [true, semantic, semantic],
      [false, text => span(text, other), text => span(text, other)],
      [false, text => span(text, value+" !important"), text => span(text, value+" !important")],
    ]) {
      document.execCommand("styleWithCSS", false, String(mode));
      box.innerHTML = input("abcde");
      const original = box.innerHTML;
      const text = box.firstChild.firstChild;
      const left = document.createRange(), right = document.createRange();
      left.setStart(text, 0);
      left.setEnd(text, 1);
      right.setStart(text, 4);
      right.setEnd(text, 5);
      selection.setBaseAndExtent(text, 3, text, 2);
      const range = selection.getRangeAt(0);
      const changed = document.queryCommandState(command) && document.execCommand(command);
      const result = box.innerHTML;
      if (!changed || result !== output("ab")+"c"+output("de") ||
          document.queryCommandState(command) || selection.getRangeAt(0) !== range ||
          selection.direction !== "backward" || selection.toString() !== "c" ||
          left.toString() !== "a" || right.toString() !== "e" ||
          !document.execCommand("undo") || box.innerHTML !== original ||
          !document.execCommand("redo") || box.innerHTML !== result)
        failures.push([command, mode, original, result]);
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("splitting a formatted run should evaluate");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_font_toggles_reuse_nested_wrappers_without_losing_ranges() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-order.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, tag, outer] of [["bold", "b", "i"], ["italic", "i", "b"]]) {
    const wrap = text => "<"+tag+">"+text+"</"+tag+">";
    const nest = text => "<"+outer+">"+text+"</"+outer+">";
    for (const css of ["false", "true"]) {
      document.execCommand("styleWithCSS", false, css);
      host.innerHTML = nest(wrap("ab"))+"cd"+nest(wrap("ef"));
      const [left, text, right] = host.childNodes;
      const reused = left.firstChild;
      const inside = document.createRange(), other = document.createRange();
      inside.selectNodeContents(reused);
      other.selectNodeContents(right.firstChild.firstChild);
      selection.setBaseAndExtent(text, 2, text, 0);
      const active = selection.getRangeAt(0);
      if (!document.execCommand(command) || host.innerHTML !== wrap(nest("ab")+"cd"+nest("ef")) ||
          host.firstChild !== reused || reused.firstChild !== left || reused.lastChild !== right ||
          selection.getRangeAt(0) !== active || selection.direction !== "backward" ||
          selection.toString() !== "cd" || inside.toString() !== "ab" || other.toString() !== "ef" ||
          !document.queryCommandState(command))
        failures.push([command, css, host.innerHTML, selection.toString(), inside.toString(), other.toString()]);
    }
  }
  document.execCommand("styleWithCSS", false, "false");
  host.innerHTML = '<font color="blue" face="monospace"><i><b>a</b></i></font>b';
  const font = host.firstChild;
  selection.setBaseAndExtent(host.lastChild, 0, host.lastChild, 1);
  if (!document.execCommand("bold") || host.firstChild.localName !== "b" ||
      host.firstChild.firstChild !== font || font.outerHTML !== '<font color="blue" face="monospace"><i>a</i></font>' ||
      host.firstChild.textContent !== "ab" || selection.toString() !== "b")
    failures.push(["font", host.innerHTML, selection.toString()]);

  for (const html of ['<i id="note"><b>a</b></i>', '<i><b>a</b>b</i>',
                      '<i style="font-weight: normal"><b>a</b></i>', '<i><strong>a</strong></i>',
                      '<i><b contenteditable="false">a</b></i>']) {
    host.innerHTML = html+"x";
    const before = host.firstChild.outerHTML;
    selection.setBaseAndExtent(host.lastChild, 0, host.lastChild, 1);
    if (!document.execCommand("bold") || host.innerHTML !== before+"<b>x</b>")
      failures.push(["separate", html, host.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("formatting between nested wrappers should evaluate");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_reuses_equivalent_font_spans_without_losing_ranges() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-span.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, tag, property, value] of [
    ["bold", "b", "font-weight", "bold"],
    ["bold", "b", "font-weight", "700"],
    ["italic", "i", "font-style", "italic"],
  ]) {
    const span = '<span style="' + property + ':' + value + '">bar</span>';
    for (const css of ["false", "true"]) {
      document.execCommand("styleWithCSS", false, css);
      for (const before of [true, false]) {
        host.innerHTML = "foo" + span + "baz";
        const wrapper = host.firstElementChild;
        const text = wrapper.firstChild;
        const live = document.createRange();
        live.selectNodeContents(text);
        if (before) selection.setBaseAndExtent(text, 1, host.firstChild, 2);
        else selection.setBaseAndExtent(text, 2, host.lastChild, 1);
        const range = selection.getRangeAt(0);
        if (!document.execCommand(command) || host.children.length !== 1 || host.firstElementChild !== wrapper
            || wrapper.textContent !== (before ? "obar" : "barb") || live.toString() !== "bar"
            || selection.getRangeAt(0) !== range || !wrapper.contains(selection.anchorNode)
            || selection.toString() !== (before ? "ob" : "rb") || !document.queryCommandState(command))
          failures.push(["partial", value, css, before, host.innerHTML]);
      }
    }

    document.execCommand("styleWithCSS", false, "false");
    const left = "<" + tag + ">foo</" + tag + ">";
    host.innerHTML = left + "mid" + span;
    const first = host.firstChild, middle = first.nextSibling, last = host.lastChild;
    const right = document.createRange(), inner = document.createRange();
    right.selectNodeContents(last);
    inner.setStart(middle, 1);
    inner.setEnd(middle, 3);
    selection.setBaseAndExtent(middle, 3, middle, 0);
    if (!document.execCommand(command) || host.childNodes.length !== 1 || first !== host.firstChild
        || first.textContent !== "foomidbar" || right.toString() !== "bar" || inner.toString() !== "id"
        || selection.anchorNode !== middle || selection.anchorOffset !== 3 || selection.focusOffset !== 0)
      failures.push(["join", value, host.innerHTML, right.toString(), inner.toString()]);

    for (const attr of ['class="note" style="' + property + ':' + value + '"',
                        'style="' + property + ':' + value + ';color:red"',
                        'style="' + property + ':' + value + ' !important"']) {
      host.innerHTML = '<span ' + attr + '>foo</span>bar';
      const original = host.firstChild;
      selection.setBaseAndExtent(host.lastChild, 0, host.lastChild, 3);
      if (!document.execCommand(command) || host.firstChild !== original || original.textContent !== "foo"
          || host.lastChild.localName !== tag || host.lastChild.textContent !== "bar")
        failures.push(["attributed", value, host.innerHTML]);
    }
  }
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_font_name_extends_runs_across_elements_with_their_own_font() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-name-runs.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const css of [false, true]) {
    document.execCommand("styleWithCSS", false, String(css));
    const wrap = text => css ? '<span style="font-family: sans-serif;">'+text+'</span>'
                             : '<font face="sans-serif">'+text+'</font>';
    for (const tag of ["code", "kbd", "samp", "tt"]) {
      const element = text => "<"+tag+">"+text+"</"+tag+">";
      for (const across of [true, false]) {
        box.innerHTML = "ab"+element("cd")+"ef";
        const original = box.innerHTML;
        const middle = box.children[0];
        if (across)
          selection.setBaseAndExtent(box.lastChild, 1, box.firstChild, 1);
        else
          selection.setBaseAndExtent(middle.firstChild, 2, middle.firstChild, 0);
        const range = selection.getRangeAt(0);
        const changed = document.execCommand("fontName", false, "sans-serif");
        const inner = element(wrap("cd"));
        const expected = across ? "a"+wrap("b"+inner+"e")+"f" : "ab"+inner+"ef";
        const result = box.innerHTML;
        if (!changed || result !== expected || box.querySelector(tag) !== middle ||
            selection.getRangeAt(0) !== range || selection.direction !== "backward" ||
            selection.toString() !== (across ? "bcde" : "cd") ||
            document.queryCommandValue("fontName") !== "sans-serif" || document.queryCommandIndeterm("fontName") ||
            !document.execCommand("undo") || box.innerHTML !== original ||
            !document.execCommand("redo") || box.innerHTML !== result)
          failures.push([css, tag, across, result]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("formatting text across an inline font change should evaluate");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_font_name_retains_other_formatting_and_applies_to_typing() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-name.test/",
        "<!doctype html><div contenteditable><font face=monospace color=red>abc</font>d</div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const events = [];
  const setFamily = value => document.execCommand("fontName", false, value);
  const family = () => document.queryCommandValue("fontName");
  const mixed = () => document.queryCommandIndeterm("fontName");
  editor.addEventListener("input", event => events.push([event.inputType, event.data]));
  selection.selectAllChildren(editor);
  const different = family() === "monospace" && mixed();
  const applied = setFamily("Arial, serif");
  const unified = family() === "Arial, serif" && !mixed() && selection.toString() === "abcd" &&
    editor.querySelector('font[color="red"]')?.textContent === "abc";
  const event = JSON.stringify(events) === '[["formatFontName","Arial, serif"]]';

  editor.textContent = "foo";
  selection.collapse(editor.firstChild, 3);
  document.execCommand("styleWithCSS", false, "true");
  const eventCount = events.length;
  const pending = setFamily("monospace") && family() === "monospace" &&
    editor.innerHTML === "foo" && events.length === eventCount;
  document.execCommand("insertParagraph");
  const restored = family() === "monospace";
  document.execCommand("italic");
  document.execCommand("insertText", false, "x");
  const typedStyle = getComputedStyle(selection.anchorNode.parentElement);
  const styled = typedStyle.fontFamily === "monospace" && typedStyle.fontStyle === "italic";
  selection.collapse(editor.firstChild, 0);
  const cleared = family() === getComputedStyle(editor).fontFamily && family() !== "monospace";
  const unchanged = editor.innerHTML;
  const invalid = setFamily("42px") && editor.innerHTML === unchanged;
  return [different, applied, unified, event, pending, restored, styled, cleared, invalid].join("|");
})()
"#,
        )
        .expect("fontName editing probe should evaluate");
    assert_eq!(result, "true|true|true|true|true|true|true|true|true");
}

#[test]
fn exec_command_font_size_uses_the_selected_font_family_for_legacy_sizes() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-size-family.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  editor.focus();
  document.execCommand("styleWithCSS", false, "false");
  for (const [from, to, expected] of [
    [0, 3, '<font face="monospace" size="7">abc</font>'],
    [0, 1, '<font face="monospace"><font size="7">a</font>bc</font>'],
    [2, 3, '<font face="monospace">ab<font size="7">c</font></font>'],
  ]) {
    editor.innerHTML = '<font face="monospace">abc</font>';
    const text = editor.firstChild.firstChild;
    getSelection().setBaseAndExtent(text, from, text, to);
    if (!document.execCommand("fontSize", false, "7") || editor.innerHTML !== expected)
      return editor.innerHTML;
    if (document.queryCommandValue("fontSize") !== "7")
      return "wrong size in " + editor.innerHTML;
  }
  return "ok";
})()
"#,
        )
        .expect("legacy font commands should preserve a monospace face");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_font_size_formats_selection_and_typing() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-font-size.test/",
        r#"<!doctype html><div contenteditable><font color=red size=2>abc</font>d</div>
           <div contenteditable="plaintext-only">plain</div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [editor, plain] = document.querySelectorAll("div");
  const selection = getSelection();
  const events = [];
  const setSize = value => document.execCommand("fontSize", false, value);
  const size = () => document.queryCommandValue("fontSize");
  const mixed = () => document.queryCommandIndeterm("fontSize");
  editor.addEventListener("input", event => events.push([event.inputType, event.data]));
  selection.selectAllChildren(editor);
  const different = document.queryCommandSupported("fontSize") &&
    document.queryCommandEnabled("fontSize") && size() === "2" && mixed();
  const applied = setSize("+1") && size() === "4" && !mixed() &&
    selection.toString() === "abcd" && editor.querySelector('font[color="red"][size="4"]')?.textContent === "abc";
  const event = JSON.stringify(events) === '[["",null]]';
  const unchanged = editor.innerHTML;
  const invalid = !setSize("2em") && editor.innerHTML === unchanged;

  editor.innerHTML = '<span style="font-size:15px">ab</span><span style="font-size:16px">cd</span>';
  selection.selectAllChildren(editor);
  const rounded = size() === "3" && mixed();

  editor.textContent = "foo";
  selection.collapse(editor.firstChild, 3);
  document.execCommand("styleWithCSS", false, "true");
  const eventCount = events.length;
  const pending = setSize("1.0e2") && size() === "1" &&
    editor.innerHTML === "foo" && events.length === eventCount;
  const typed = document.execCommand("insertText", false, "x") && size() === "1" &&
    editor.querySelector("span")?.style.fontSize === "x-small" && editor.textContent === "foox";
  selection.selectAllChildren(editor);
  const largest = setSize("100") && size() === "7" && !mixed() &&
    [...editor.querySelectorAll('font[size="7"]')].map(font => font.textContent).join("") === "foox";

  selection.selectAllChildren(plain);
  const plaintext = !document.queryCommandEnabled("fontSize") && !setSize("4");
  return JSON.stringify({different, applied, event, invalid, rounded, pending, typed, largest, plaintext});
})()
"#,
        )
        .expect("fontSize editing probe should evaluate");
    assert_eq!(
        result,
        r#"{"different":true,"applied":true,"event":true,"invalid":true,"rounded":true,"pending":true,"typed":true,"largest":true,"plaintext":true}"#
    );
}

#[test]
fn exec_command_scripts_leave_a_trailing_placeholder_outside_the_split_wrapper() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-script-break.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  for (const [command, tag] of [["superscript", "sup"], ["subscript", "sub"]]) {
    for (const css of [true, false]) {
      document.execCommand("styleWithCSS", false, css);
      const wrap = html => "<" + tag + ">" + html + "</" + tag + ">";
      for (const [tail, suffix, expected] of [
        ["<br>", "", "<br>"],
        ["<br>", "next", wrap("<br>") + "next"],
        ["<br><br>", "", wrap("<br><br>")],
        ['<br contenteditable="false">', "", wrap('<br contenteditable="false">')],
      ]) {
        editor.innerHTML = "foo" + wrap("bar" + tail) + suffix;
        const text = editor.firstElementChild.firstChild;
        const br = editor.querySelector("br");
        selection.setBaseAndExtent(text, 3, text, 0);
        const range = selection.getRangeAt(0);
        if (!document.execCommand(command) ||
            editor.innerHTML !== "foobar" + expected ||
            editor.querySelector("br") !== br || selection.getRangeAt(0) !== range ||
            selection.toString() !== "bar" || selection.direction !== "backward") {
          return [command, css, tail, suffix, editor.innerHTML, selection.toString()].join("|");
        }
      }
    }
  }
  return "ok";
})()
"#,
        )
        .expect("script position changes should preserve line breaks and the live selection");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_scripts_switch_positions_and_preserve_unselected_formatting() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-script-position.test/",
        r#"<!doctype html><div contenteditable><sub>abc</sub><span style="vertical-align:top;color:red">de</span>f</div>
           <div contenteditable="plaintext-only">plain</div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [editor, plain] = document.querySelectorAll("div");
  const selection = getSelection();
  const sub = "subscript";
  const sup = "superscript";
  const state = name => document.queryCommandState(name);
  const mixed = name => document.queryCommandIndeterm(name);
  const events = [];
  editor.addEventListener("input", event => events.push([event.inputType, event.data, event.isTrusted]));

  selection.setBaseAndExtent(editor.children[1].firstChild, 1, editor.firstChild.firstChild, 1);
  const range = selection.getRangeAt(0);
  const before = document.queryCommandSupported(sub) && document.queryCommandEnabled(sup) &&
    !state(sub) && mixed(sub) && !state(sup) && !mixed(sup);
  document.execCommand("styleWithCSS", false, "true");
  const switched = document.execCommand(sup) && state(sup) && !mixed(sup) && !state(sub) &&
    editor.querySelector("sup")?.textContent === "bcd" && selection.toString() === "bcd" &&
    selection.direction === "backward" && selection.getRangeAt(0) === range;
  const preserved = editor.querySelector("sub")?.textContent === "a" &&
    editor.querySelector("sup span")?.style.color === "red" &&
    editor.querySelector("sup span")?.style.verticalAlign === "" &&
    editor.querySelector("sup + span")?.style.verticalAlign === "top";
  const removed = document.execCommand(sup) && !state(sup) && !editor.querySelector("sup") &&
    selection.toString() === "bcd";
  const dispatched = JSON.stringify(events) ===
    '[["formatSuperscript",null,true],["formatSuperscript",null,true]]';

  editor.innerHTML = "<sup><sub>ghi</sub></sup>";
  const nestedText = editor.querySelector("sub").firstChild;
  selection.setBaseAndExtent(nestedText, 1, nestedText, 2);
  const nested = mixed(sub) && mixed(sup) && !state(sub) && !state(sup);
  const normalized = document.execCommand(sub) && !mixed(sub) && state(sub) &&
    editor.innerHTML === "<sub>ghi</sub>" && selection.toString() === "h";

  editor.innerHTML = "<sup>ab</sup>";
  selection.collapse(editor.firstChild.firstChild, 1);
  const eventCount = events.length;
  const pending = document.execCommand(sub) && state(sub) && !state(sup) &&
    editor.innerHTML === "<sup>ab</sup>" && events.length === eventCount;
  const typed = document.execCommand("insertText", false, "x") && state(sub) &&
    editor.innerHTML === "<sup>a</sup><sub>x</sub><sup>b</sup>";
  const reset = document.execCommand(sub) && !state(sub) &&
    document.execCommand("insertText", false, "y") && editor.textContent === "axyb" &&
    !selection.anchorNode.parentElement.closest("sub, sup");

  selection.selectAllChildren(plain);
  const plaintext = !document.queryCommandEnabled(sub) && !document.execCommand(sup);
  return JSON.stringify({before, switched, preserved, removed, dispatched, nested, normalized,
    pending, typed, reset, plaintext});
})()
"#,
        )
        .expect("script position editing probe should evaluate");
    assert_eq!(
        result,
        r#"{"before":true,"switched":true,"preserved":true,"removed":true,"dispatched":true,"nested":true,"normalized":true,"pending":true,"typed":true,"reset":true,"plaintext":true}"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_inline_style_shortcuts_are_cancelable_and_use_the_live_editor() {
    let mut vm = new_parsed_test_vm(
        "https://format-shortcuts.test/",
        "<!doctype html><div contenteditable>text</div><div contenteditable>other</div>",
    );
    vm.eval(
        r#"
        const [editor, other] = document.querySelectorAll('div');
        const log = [];
        const select = e => { e.focus(); getSelection().selectAllChildren(e); };
        select(editor);
        document.addEventListener('beforeinput', e => {
          log.push([e.type, e.inputType, e.target === editor, e.data === null].join('/'));
          if (e.inputType === 'formatItalic') e.preventDefault();
          if (e.inputType === 'formatUnderline') select(other);
        });
        document.addEventListener('input', e => log.push(e.type + '/' + e.inputType));
        "#,
    )
    .unwrap();
    let accelerator = if cfg!(target_os = "macos") { 4 } else { 2 };
    vm.dispatch_key_event("keydown", "b", "KeyB", "", accelerator, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("[log.join('|'), document.queryCommandState('bold')].join('|')")
            .unwrap(),
        "beforeinput/formatBold/true/true|input/formatBold|true"
    );
    assert_eq!(
        vm.eval("document.execCommand('undo') && editor.innerHTML === 'text'")
            .unwrap(),
        "true"
    );
    vm.eval("select(editor); log.length = 0;").unwrap();
    for (key, code) in [("i", "KeyI"), ("u", "KeyU")] {
        vm.dispatch_key_event("keydown", key, code, "", accelerator, false, false)
            .unwrap();
    }
    assert_eq!(
        vm.eval("[...log, editor.innerHTML, other.innerHTML].join('|')")
            .unwrap(),
        "beforeinput/formatItalic/true/true|beforeinput/formatUnderline/true/true|text|other"
    );
}

#[test]
fn exec_command_inline_style_ignores_collapsed_selection_edges() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-inline-spaces.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const bold = () => document.execCommand("bold");
  const all = () => selection.selectAllChildren(editor);
  editor.innerHTML = "<p><strong>one</strong></p> <p> <strong>two</strong> </p>";
  all();
  const active = document.queryCommandState("bold") && !document.queryCommandIndeterm("bold");
  const removed = bold() && editor.innerHTML === "<p>one</p> <p> two </p>";

  editor.innerHTML = ' <span contenteditable="false">A</span> ; <span contenteditable="false">B</span> ';
  all();
  const islands = document.execCommand("superscript") && editor.firstChild.data === " " &&
    editor.lastChild.data === " " && editor.querySelector("sup")?.textContent === " ; ";

  editor.textContent = "  X";
  const text = editor.firstChild;
  selection.setBaseAndExtent(text, 0, text, 2);
  let events = 0;
  editor.addEventListener("input", () => events++);
  const collapsed = bold() && editor.firstChild === text && editor.innerHTML === "  X" && events === 0;

  editor.innerHTML = "<span>A</span> <span>B</span>";
  selection.setBaseAndExtent(editor, 1, editor, 2);
  const separation = bold() && editor.querySelector("b")?.textContent === " ";

  editor.style.whiteSpace = "pre";
  editor.textContent = " ";
  all();
  const preserved = bold() && editor.querySelector("b")?.textContent === " ";

  editor.style.whiteSpace = "pre-line";
  editor.textContent = "A\n  B";
  selection.setBaseAndExtent(editor.firstChild, 2, editor.firstChild, 4);
  const afterBreak = bold() && editor.innerHTML === "A\n  B";
  return JSON.stringify({active, removed, islands, collapsed, separation, preserved, afterBreak});
})()
"#,
        )
        .expect("inline editing whitespace probe should evaluate");
    assert_eq!(
        result,
        r#"{"active":true,"removed":true,"islands":true,"collapsed":true,"separation":true,"preserved":true,"afterBreak":true}"#
    );
}

#[test]
fn exec_command_inline_decorations_preserve_unselected_text_and_other_lines() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-text-decoration.test/",
        "<!doctype html><div contenteditable><u>one</u> two</div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const state = name => document.queryCommandState(name);
  const events = [];
  editor.addEventListener("input", event => events.push([event.inputType, event.data, event.isTrusted]));
  selection.selectAllChildren(editor);
  const mixed = document.queryCommandIndeterm("underline") && !state("underline");
  const applied = document.queryCommandEnabled("strikeThrough") && document.execCommand("strikeThrough")
    && state("strikeThrough") && selection.toString() === "one two";
  const event = JSON.stringify(events) === '[["formatStrikeThrough",null,true]]';

  editor.innerHTML = '<p id="block" style="text-decoration: underline line-through wavy red">abcdef</p>';
  const block = editor.querySelector("p");
  const text = block.firstChild;
  selection.setBaseAndExtent(text, 4, text, 2);
  const range = selection.getRangeAt(0);
  document.execCommand("styleWithCSS", false, "true");
  const removed = state("underline") && state("strikeThrough") && document.execCommand("underline")
    && !state("underline") && state("strikeThrough") && selection.toString() === "cd";
  const preserved = selection.direction === "backward" && selection.getRangeAt(0) === range
    && block.parentNode === editor && block.textContent === "abcdef"
    && block.style.textDecorationLine === "line-through";
  const sides = [...block.children].map(span => [
    span.textContent, span.style.textDecorationLine, span.style.textDecorationStyle,
  ]);
  const appearance = JSON.stringify(sides) === '[["ab","underline","wavy"],["ef","underline","wavy"]]';

  editor.innerHTML = "<u><s>ab</s></u>";
  selection.collapse(editor.querySelector("s").firstChild, 1);
  const pending = document.execCommand("underline") && !state("underline") && state("strikeThrough");
  const typed = document.execCommand("insertText", false, "X") && editor.textContent === "aXb"
    && selection.anchorNode.data === "X" && !selection.anchorNode.parentElement.closest("u")
    && !state("underline") && state("strikeThrough");
  selection.collapse(editor.querySelector("span").firstChild, 0);
  const cleared = state("underline");
  return JSON.stringify({mixed, applied, event, removed, preserved, appearance, pending, typed, cleared});
})()
"#,
        )
        .expect("inline decoration editing probe should evaluate");
    assert_eq!(
        result,
        r#"{"mixed":true,"applied":true,"event":true,"removed":true,"preserved":true,"appearance":true,"pending":true,"typed":true,"cleared":true}"#
    );
}

#[test]
fn exec_command_rebuilds_the_explicit_decoration_of_a_selected_span() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-decoration.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  document.execCommand("styleWithCSS", false, "true");
  for (const [command, original, expected] of [
    ["underline", "line-through dotted blue", "underline line-through"],
    ["strikeThrough", "blink underline overline", "underline overline line-through"],
    ["underline", "blink underline overline line-through", "overline line-through"],
    ["strikeThrough", "underline line-through wavy red 2px", "underline"],
  ]) {
    box.innerHTML = 'a<span style="color:green; text-decoration:' + original + '">bcd</span>e';
    const before = box.innerHTML;
    const span = box.firstElementChild;
    selection.setBaseAndExtent(span.firstChild, 3, span.firstChild, 0);
    if (!document.execCommand(command) || box.firstElementChild !== span ||
        span.style.textDecoration !== expected || span.style.color !== "green" ||
        selection.direction !== "backward" || selection.toString() !== "bcd")
      return [command, original, box.innerHTML].join("|");
    const after = box.innerHTML;
    if (!document.execCommand("undo") || box.innerHTML !== before ||
        !document.execCommand("redo") || box.innerHTML !== after)
      return "history: " + original;
  }

  box.innerHTML = '<span style="text-decoration:underline line-through dotted blue">abc</span>';
  const span = box.firstChild;
  selection.setBaseAndExtent(span.firstChild, 1, span.firstChild, 2);
  if (!document.execCommand("underline") || span.style.textDecorationLine !== "line-through" ||
      span.style.textDecorationStyle !== "dotted" || span.style.textDecorationColor !== "blue" ||
      selection.toString() !== "b")
    return box.innerHTML;

  box.innerHTML = '<span style="text-decoration:underline blink red">abc</span>';
  selection.selectAllChildren(box.firstChild);
  return document.execCommand("underline") && box.innerHTML === "abc" ? "ok" : box.innerHTML;
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_inline_decorations_join_selected_runs() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-decoration.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  box.focus();
  for (const css of [true, false]) {
    document.execCommand("styleWithCSS", false, String(css));
    for (const tag of ["u", "strike", "s"]) {
      const underline = tag === "u";
      const command = underline ? "underline" : "strikeThrough";
      const line = underline ? "underline" : "line-through";
      for (const content of ["bar", "<b>bar</b>"]) {
        box.innerHTML = `foo<${tag}>${content}</${tag}>baz`;
        const original = box.innerHTML;
        const bold = box.querySelector("b");
        selection.setBaseAndExtent(box.lastChild, 1, box.firstChild, 2);
        const range = selection.getRangeAt(0);
        if (!document.execCommand(command) || !document.queryCommandState(command) ||
            selection.getRangeAt(0) !== range || selection.direction !== "backward" ||
            selection.toString() !== "obarb")
          failures.push([css, tag, content, "selection", box.innerHTML]);
        const run = box.firstElementChild;
        if (box.childNodes.length !== 3 || box.firstChild.data !== "fo" || box.lastChild.data !== "az" ||
            !run || run.innerHTML !== "o" + content + "b" || box.querySelector("b") !== bold ||
            (css ? run.localName !== "span" || run.style.textDecorationLine !== line
                 : run.localName !== (underline ? "u" : "strike")))
          failures.push([css, tag, content, "wrapping", box.innerHTML]);
        const changed = box.innerHTML;
        if (!document.execCommand("undo") || box.innerHTML !== original ||
            !document.execCommand("redo") || box.innerHTML !== changed)
          failures.push([css, tag, content, "history", box.innerHTML]);
      }
    }
  }
  document.execCommand("styleWithCSS", false, "true");
  for (const html of ['<u id="kept">bar</u>', '<u>b<i contenteditable="false">a</i>r</u>', '<u>bar</u>']) {
    box.innerHTML = "foo" + html + "baz";
    const original = box.firstElementChild;
    const partial = html === "<u>bar</u>";
    const end = partial ? original.firstChild : box.lastChild;
    selection.setBaseAndExtent(box.firstChild, 2, end, 1);
    if (!document.execCommand("underline") || original.parentNode !== box ||
        original.outerHTML !== html || selection.toString() !== (partial ? "ob" : "obarb"))
      failures.push(["preserved", html, box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("editing a mixed selection should join the matching decoration runs");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_decorations_extend_adjacent_css_lines() {
    let mut vm = new_parsed_test_vm(
        "https://inline-decoration.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const css of [false, true]) {
    document.execCommand("styleWithCSS", false, String(css));
    for (const [command, line] of [["underline", "underline"], ["strikeThrough", "line-through"]]) {
      for (const property of ["text-decoration", "text-decoration-line"]) {
        for (const prepend of [false, true]) {
          box.innerHTML = 'foo<span style="' + property + ':' + line + '">bar</span>baz';
          const span = box.firstElementChild;
          const original = box.innerHTML;
          if (prepend)
            selection.setBaseAndExtent(span.firstChild, 1, box.firstChild, 2);
          else
            selection.setBaseAndExtent(span.firstChild, 2, box.lastChild, 1);
          const range = selection.getRangeAt(0);
          const text = prepend ? "ob" : "rb";
          if (!document.queryCommandIndeterm(command) || !document.execCommand(command) ||
              box.childElementCount !== 1 || box.firstElementChild !== span ||
              span.textContent !== (prepend ? "obar" : "barb") || box.textContent !== "foobarbaz" ||
              selection.getRangeAt(0) !== range || selection.toString() !== text ||
              selection.direction !== (prepend ? "backward" : "forward") ||
              !document.queryCommandState(command) || document.queryCommandIndeterm(command))
            failures.push([original, css, prepend, box.innerHTML, selection.toString()]);
          const changed = box.innerHTML;
          if (!document.execCommand("undo") || box.innerHTML !== original ||
              !document.execCommand("redo") || box.innerHTML !== changed)
            failures.push(["history", original, box.innerHTML]);
        }
      }
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_decorations_do_not_extend_attributed_or_styled_runs() {
    let mut vm = new_parsed_test_vm(
        "https://inline-decoration.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  for (const css of [false, true]) {
    document.execCommand("styleWithCSS", false, String(css));
    for (const attributes of [
      'id="kept" style="text-decoration:underline"',
      'style="text-decoration:underline; color:red"',
      'style="text-decoration-line:underline; font-weight:bold"',
      'style="text-decoration:underline !important"',
      'style="text-decoration:underline overline"',
      'style="text-decoration:underline dotted blue"',
      'style="text-decoration:underline; --other:1"',
    ]) {
      box.innerHTML = 'foo<span ' + attributes + '>bar</span>';
      const span = box.firstElementChild;
      selection.setBaseAndExtent(box.firstChild, 2, span.firstChild, 1);
      if (!document.execCommand("underline") || span.parentNode !== box ||
          span.textContent !== "bar" || box.childElementCount !== 2 ||
          selection.toString() !== "ob" || !document.queryCommandState("underline"))
        return [css, attributes, box.innerHTML].join("|");
    }
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_inline_decorations_replace_only_the_selected_strike_alias() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-strike-alias.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const css of ["true", "false"]) {
    document.execCommand("styleWithCSS", false, css);
    for (const line of ["underline", "overline"]) {
      for (const partial of [false, true]) {
        box.innerHTML = 'a<s style="text-decoration:' + line + '">bcd</s>e';
        const original = box.innerHTML;
        const text = box.firstElementChild.firstChild;
        const other = document.createRange();
        other.setStart(text, 1);
        other.setEnd(text, 2);
        selection.setBaseAndExtent(text, partial ? 2 : 3, text, partial ? 1 : 0);
        const range = selection.getRangeAt(0);
        if (document.queryCommandState("strikeThrough") || !document.execCommand("strikeThrough") ||
            !document.queryCommandState("strikeThrough") || selection.getRangeAt(0) !== range ||
            selection.direction !== "backward" || selection.toString() !== (partial ? "c" : "bcd") ||
            other.toString() !== "c")
          failures.push([css, line, partial, "selection", box.innerHTML]);
        const target = box.children[partial ? 1 : 0];
        const outside = Array.from(box.querySelectorAll("s"));
        if (box.textContent !== "abcde" || outside.length !== (partial ? 2 : 0) ||
            outside.some((el, i) => el.textContent !== "bd"[i] || el.style.textDecorationLine !== line) ||
            !target || target.textContent !== selection.toString() ||
            (css === "true"
              ? target.localName !== "span" || target.style.textDecorationLine !== line + " line-through" ||
                target.style.length !== 1
              : target.localName !== (line === "underline" ? "u" : "span") ||
                target.firstChild.localName !== "strike" || getComputedStyle(target).textDecorationLine !== line))
          failures.push([css, line, partial, "wrapping", box.innerHTML]);
        const changed = box.innerHTML;
        if (!document.execCommand("undo") || box.innerHTML !== original ||
            !document.execCommand("redo") || box.innerHTML !== changed)
          failures.push([css, line, partial, "history", box.innerHTML]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("strikeThrough should retain the selected alias's other decoration");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_inline_decorations_respect_overridden_tag_defaults() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-decoration.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const css of ["true", "false"]) {
    document.execCommand("styleWithCSS", false, css);
    for (const partial of [false, true]) {
      box.innerHTML = 'a<u style="text-decoration:line-through">bcd</u>e';
      const original = box.innerHTML;
      const tag = box.firstElementChild;
      const text = tag.firstChild;
      const other = document.createRange();
      other.setStart(text, 1);
      other.setEnd(text, 2);
      selection.setBaseAndExtent(text, partial ? 2 : 3, text, partial ? 1 : 0);
      const range = selection.getRangeAt(0);
      if (document.queryCommandState("underline") || !document.execCommand("underline") ||
          !document.queryCommandState("underline") || !document.queryCommandState("strikeThrough") ||
          selection.toString() !== (partial ? "c" : "bcd") || selection.direction !== "backward" ||
          selection.getRangeAt(0) !== range || other.toString() !== "c")
        failures.push([css, partial, "selection", box.innerHTML]);
      const wrapper = partial ? tag.firstElementChild : box.firstElementChild;
      if (!wrapper || wrapper.localName !== (css === "true" ? "span" : "u") ||
          (css === "true" && wrapper.style.textDecorationLine !== "underline") ||
          wrapper.textContent !== selection.toString() || tag.textContent !== "bcd" ||
          tag.style.textDecorationLine !== "line-through" ||
          (partial ? tag.parentNode !== box : tag.parentNode !== wrapper))
        failures.push([css, partial, "wrapping", box.innerHTML]);
      const changed = box.innerHTML;
      if (!document.execCommand("undo") || box.innerHTML !== original ||
          !document.execCommand("redo") || box.innerHTML !== changed)
        failures.push([css, partial, "history", box.innerHTML]);
    }
  }
  box.innerHTML = '<s style="text-decoration:overline">abc</s>';
  const strike = box.firstChild;
  document.execCommand("styleWithCSS", false, "false");
  selection.selectAllChildren(strike);
  if (!document.execCommand("underline") || box.firstChild.localName !== "u" ||
      strike.parentNode !== box.firstChild || strike.style.textDecorationLine !== "overline")
    failures.push(["overline", box.innerHTML]);
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("editing an overridden text decoration should preserve the original element");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_decorates_a_selected_span_without_replacing_it() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-decoration.test/",
        "<!doctype html><style>.marked {text-decoration: line-through}</style><div contenteditable></div>",
    );
    let result = vm.eval(
        r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, line, tag] of [
    ["underline", "underline", "u"], ["strikeThrough", "line-through", "strike"],
  ]) {
    for (const css of [true, false]) {
      box.innerHTML = 'a<span>word</span>b';
      const span = box.querySelector("span");
      if (command === "underline") {
        span.id = "label";
        span.className = "marked";
      }
      const before = box.innerHTML;
      document.execCommand("styleWithCSS", false, String(css));
      selection.setBaseAndExtent(span.firstChild, 4, span.firstChild, 0);
      if (!document.execCommand(command) || span.parentNode !== box ||
          selection.toString() !== "word" || selection.direction !== "backward" ||
          (css ? span.childElementCount || span.style.textDecorationLine !== line
               : span.firstElementChild?.localName !== tag))
        failures.push([command, css, box.innerHTML]);
      const after = box.innerHTML;
      if (!document.execCommand("undo") || box.innerHTML !== before ||
          !document.execCommand("redo") || box.innerHTML !== after)
        failures.push([command, css, "history", box.innerHTML]);
    }
  }

  document.execCommand("styleWithCSS", false, "true");
  box.innerHTML = '<span>word</span>';
  const partial = box.firstChild;
  selection.setBaseAndExtent(partial.firstChild, 1, partial.firstChild, 3);
  document.execCommand("underline");
  if (partial.hasAttribute("style") || partial.firstElementChild?.textContent !== "or")
    failures.push(["partial", box.innerHTML]);

  box.innerHTML = '<span>hello</span> <span>world</span>';
  const [first, last] = box.children;
  selection.setBaseAndExtent(first.firstChild, 0, last.firstChild, 5);
  document.execCommand("underline");
  if (first.parentNode !== last.parentNode || first.parentNode === box ||
      first.hasAttribute("style") || last.hasAttribute("style") ||
      first.parentNode.style.textDecorationLine !== "underline")
    failures.push(["siblings", box.innerHTML]);

  box.innerHTML = '<p>one</p><p> <span style="text-decoration-color:red">two</span> </p><p>three</p>';
  const middle = box.querySelector("span");
  const color = middle.style.textDecorationColor;
  selection.setBaseAndExtent(box.firstChild.firstChild, 0, box.lastChild.firstChild, 5);
  document.execCommand("underline");
  if (middle.parentNode !== box.children[1] || middle.style.textDecorationLine !== "underline" ||
      !color || middle.style.textDecorationColor !== color)
    failures.push(["blocks", box.innerHTML]);
  return JSON.stringify(failures);
})()
"#,
    ).expect("editing a selected span should preserve its identity and the selection");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_inline_decorations_keep_insertions_and_deletions() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-modifications.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [tag, command, wrapper] of [["ins", "strikeThrough", "strike"], ["del", "underline", "u"]]) {
    for (const css of ["true", "false"]) {
      document.execCommand("styleWithCSS", false, css);
      box.innerHTML = 'a<' + tag + ' cite="change" datetime="2026-01-02">bcd</' + tag + '>e';
      const original = box.innerHTML;
      const change = box.firstElementChild;
      const text = change.firstChild;
      const other = document.createRange();
      other.setStart(text, 1);
      other.setEnd(text, 2);
      selection.setBaseAndExtent(text, 3, text, 0);
      const range = selection.getRangeAt(0);
      if (!document.execCommand(command) || change.parentNode !== box ||
          change.getAttribute("cite") !== "change" || change.getAttribute("datetime") !== "2026-01-02" ||
          selection.getRangeAt(0) !== range || selection.direction !== "backward" ||
          selection.toString() !== "bcd" || other.toString() !== "c" ||
          !document.queryCommandState("strikeThrough") || !document.queryCommandState("underline"))
        failures.push([tag, css, "selection", box.innerHTML]);
      if (css === "true"
          ? change.firstChild !== text || change.style.textDecorationLine !== "underline line-through"
          : change.innerHTML !== "<" + wrapper + ">bcd</" + wrapper + ">")
        failures.push([tag, css, "decoration", box.innerHTML]);
      const changed = box.innerHTML;
      if (!document.execCommand("undo") || box.innerHTML !== original ||
          !document.execCommand("redo") || box.innerHTML !== changed)
        failures.push([tag, css, "history", box.innerHTML]);
    }
  }
  document.execCommand("styleWithCSS", false, "true");
  box.innerHTML = '<del style="text-decoration-color: red; text-decoration-style: wavy">abc</del>';
  const del = box.firstChild;
  selection.selectAllChildren(del);
  if (!document.execCommand("underline") || del.parentNode !== box ||
      del.style.textDecorationColor !== "red" || del.style.textDecorationStyle !== "wavy" ||
      del.style.textDecorationLine !== "underline line-through")
    failures.push(["appearance", box.innerHTML]);
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("editing an insertion or deletion should preserve its markup");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_strikethrough_keeps_unselected_semantic_runs() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-strikethrough.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const css of ["false", "true"]) {
    document.execCommand("styleWithCSS", false, css);
    box.innerHTML = "<s>ab<i>cd</i>e</s>";
    const initial = box.innerHTML;
    const source = box.firstChild;
    const [left, italic, right] = source.childNodes;
    const tail = document.createRange();
    tail.selectNodeContents(right);
    selection.setBaseAndExtent(italic.firstChild, 1, left, 1);
    const range = selection.getRangeAt(0);
    const rest = css === "true"
      ? '<span style="text-decoration-line: line-through;">d</span>' : "<strike>d</strike>";
    const expected = "<s>a</s>b<i>c" + rest + "</i><s>e</s>";
    if (!document.execCommand("strikeThrough") || box.innerHTML !== expected ||
        box.firstChild !== source || italic.parentNode !== box || box.lastChild.firstChild !== right ||
        selection.direction !== "backward" || selection.toString() !== "bc" ||
        selection.getRangeAt(0) !== range || tail.toString() !== "e" ||
        document.queryCommandState("strikeThrough"))
      failures.push([css, "split", box.innerHTML, selection.toString(), tail.toString()]);
    if (!document.execCommand("undo") || box.innerHTML !== initial ||
        !document.execCommand("redo") || box.innerHTML !== expected || selection.toString() !== "bc")
      failures.push([css, "history", box.innerHTML]);

    box.innerHTML = "<s>abcd</s>";
    const text = box.firstChild.firstChild;
    selection.setBaseAndExtent(text, 1, text, 3);
    if (!document.execCommand("strikeThrough") || box.innerHTML !== "<s>a</s>bc<s>d</s>" ||
        selection.toString() !== "bc")
      failures.push([css, "text", box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("strikeThrough should preserve the unselected parts of s");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_underline_preserves_the_prefix_when_clearing_a_suffix() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-underline.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  box.focus();
  for (const css of [true, false]) {
    document.execCommand("styleWithCSS", false, css);
    for (const backward of [true, false]) {
      for (const edge of ["text", "parent", "next"]) {
        box.innerHTML = "<i><u>abcd</u>ef</i>";
        const original = box.innerHTML;
        const parent = box.firstChild, underline = parent.firstChild, text = underline.firstChild;
        const start = [text, 2];
        const end = edge === "text" ? [text, 4] : edge === "parent" ? [parent, 1] : [parent.lastChild, 0];
        if (backward) selection.setBaseAndExtent(...end, ...start);
        else selection.setBaseAndExtent(...start, ...end);
        const range = selection.getRangeAt(0);
        const expected = "<i><u>ab</u>cdef</i>";
        if (!document.execCommand("underline") || box.innerHTML !== expected ||
            parent.firstChild !== underline || underline.firstChild !== text ||
            selection.getRangeAt(0) !== range || selection.toString() !== "cd" ||
            selection.direction !== (backward ? "backward" : "forward") ||
            document.queryCommandState("underline") || !document.queryCommandState("italic"))
          return [css, backward, edge, box.innerHTML, selection.toString()].join("|");
        if (!document.execCommand("undo") || box.innerHTML !== original ||
            !document.execCommand("redo") || box.innerHTML !== expected || selection.toString() !== "cd")
          return [css, backward, edge, "history", box.innerHTML].join("|");
      }
    }
  }
  return "ok";
})()
"#).expect("removing a suffix should retain the original underline element");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_strikethrough_keeps_both_tags_across_runs() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-strike-runs.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  for (const css of ["true", "false"]) {
    document.execCommand("styleWithCSS", false, css);
    for (const [left, right] of [["strike", "s"], ["s", "strike"], ["strike", "strike"]]) {
      for (const backward of [false, true]) {
        const original = `<${left}>foo</${left}><${right}>bar</${right}>`;
        const expected = `<${left}>fo</${left}>ob<${right}>ar</${right}>`;
        box.innerHTML = original;
        const first = box.firstChild;
        const start = first.firstChild, end = box.lastChild.firstChild;
        if (backward) selection.setBaseAndExtent(end, 1, start, 2);
        else selection.setBaseAndExtent(start, 2, end, 1);
        const range = selection.getRangeAt(0);
        if (!document.execCommand("strikeThrough") || box.innerHTML !== expected ||
            box.firstChild !== first || selection.getRangeAt(0) !== range ||
            selection.direction !== (backward ? "backward" : "forward") ||
            selection.toString() !== "ob" || document.queryCommandState("strikeThrough"))
          return [css, original, "remove", box.innerHTML, selection.toString()].join("|");
        if (!document.execCommand("undo") || box.innerHTML !== original ||
            !document.execCommand("redo") || box.innerHTML !== expected || selection.toString() !== "ob")
          return [css, original, "history", box.innerHTML, selection.toString()].join("|");
      }
    }
  }
  return "ok";
})()
"#,
        )
        .expect("strikeThrough should only clear the selected parts of adjacent runs");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_inline_values_notify_selected_content_without_mutations() {
    let mut vm = new_parsed_test_vm(
        "https://inline-value-input.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  box.style.fontFamily = "serif";
  box.focus();
  const sel = getSelection(), events = [], failures = [];
  box.onbeforeinput = () => events.push("beforeinput");
  box.oninput = e => events.push([e.inputType, e.data, e.dataTransfer === null,
    e.target === box && e.isTrusted && e.bubbles && !e.cancelable]);
  const exec = (command, value) => document.execCommand(command, false, value);

  box.innerHTML = "foo<b>bar</b>baz";
  const bold = box.querySelector("b"), text = bold.firstChild;
  sel.setBaseAndExtent(bold, 1, text, 0);
  function check(command, value, type, data, result) {
    const ok = exec(command, value);
    const delivered = events.splice(0);
    if (ok !== result || JSON.stringify(delivered) !== JSON.stringify([[type, data, true, true]]) ||
        box.innerHTML !== "foo<b>bar</b>baz" || sel.anchorNode !== bold || sel.anchorOffset !== 1 ||
        sel.focusNode !== text || sel.focusOffset !== 0 || sel.toString() !== "bar")
      failures.push([command, value, ok, delivered, box.innerHTML]);
  }
  for (const command of ["foreColor", "backColor", "hiliteColor"]) {
    const type = command === "foreColor" ? "formatFontColor" : "formatBackColor";
    check(command, "", type, "", true);
    check(command, "Not-A-Color", type, "Not-A-Color", true);
    check(command, "rEsEt", type, "reset", true);
    check(command, "CuRrEnTcOlOr", type, "currentcolor", false);
  }
  check("fontName", "", "formatFontName", "", true);
  check("fontName", "serif", "formatFontName", "serif", true);
  if (exec("fontSize", "bad") || exec("undo") || events.length)
    failures.push(["history", events.splice(0)]);

  sel.collapse(text, 1);
  if (!exec("foreColor", "green") || !exec("foreColor", "invalid") ||
      exec("backColor", "currentColor") || !exec("fontName", "") || events.length ||
      document.queryCommandValue("foreColor") !== "rgb(0, 128, 0)")
    failures.push(["caret", events.splice(0)]);
  for (const html of ["<span></span>", '<span contenteditable="false">x</span>']) {
    box.innerHTML = html;
    sel.selectAllChildren(box);
    exec("backColor", "Not-A-Color");
    if (box.innerHTML !== html || events.length) failures.push(["empty", html, events.splice(0)]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("inline value commands on ranges and carets");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_colors_preserve_other_formatting_across_selection_and_typing() {
    let mut vm = new_parsed_test_vm(
        "https://inline-color-editing.test/",
        r#"<!doctype html><style>:link { color: blue }</style>
           <div contenteditable><font face="monospace" color="red">ab</font>cd</div>"#,
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const events = [];
  const exec = (command, data) => document.execCommand(command, false, data);
  const value = command => document.queryCommandValue(command);
  editor.addEventListener("input", event => events.push([event.inputType, event.data]));
  const font = editor.querySelector("font");
  selection.setBaseAndExtent(editor.lastChild, 2, font.firstChild, 0);
  const range = selection.getRangeAt(0);
  const mixed = document.queryCommandIndeterm("foreColor") && value("foreColor") === "rgb(255, 0, 0)";
  const foreground = exec("foreColor", "00ff00") && font.parentNode === editor
    && font.getAttribute("color") === "#00ff00" && font.getAttribute("face") === "monospace"
    && value("foreColor") === "rgb(0, 255, 0)" && !document.queryCommandIndeterm("foreColor");
  const retainedRange = selection.getRangeAt(0) === range && selection.direction === "backward"
    && selection.toString() === "abcd";
  const fontEvent = JSON.stringify(events) === '[["formatFontColor","rgb(0, 255, 0)"]]';

  editor.innerHTML = '<p style="background-color: tan"><span style="background-color: yellow; font-style: italic">abcd</span></p>';
  const parent = editor.querySelector("span");
  selection.setBaseAndExtent(parent.firstChild, 1, parent.firstChild, 3);
  const originalHighlight = value("backColor") === "rgb(255, 255, 0)"
    && value("backColor") === value("hiliteColor");
  const highlighted = exec("hiliteColor", "cyan") && selection.toString() === "bc"
    && value("backColor") === "rgb(0, 255, 255)" && getComputedStyle(parent).fontStyle === "italic"
    && getComputedStyle(parent).backgroundColor === "rgb(255, 255, 0)";
  const backgroundEvent = JSON.stringify(events.at(-1)) === '["formatBackColor","rgb(0, 255, 255)"]';

  editor.innerHTML = '<span style="background-color:yellow">ab</span>';
  selection.collapse(editor.firstChild.firstChild, 1);
  const pending = exec("backColor", "transparent") && exec("foreColor", "rgba(0, 0, 255, .5)")
    && editor.textContent === "ab";
  const typed = exec("insertText", "X") && editor.textContent === "aXb"
    && selection.anchorNode.data === "X"
    && getComputedStyle(selection.anchorNode.parentElement).color === "rgba(0, 0, 255, 0.5)"
    && value("hiliteColor") === "rgba(0, 0, 0, 0)";
  const sides = [...editor.children].filter(node => getComputedStyle(node).backgroundColor === "rgb(255, 255, 0)")
    .map(node => node.textContent).join("|") === "a|b";
  const beforeInvalid = editor.innerHTML;
  const invalid = exec("foreColor", "not-a-color") && editor.innerHTML === beforeInvalid;

  editor.textContent = "foobar";
  selection.selectAllChildren(editor);
  const rejected = !exec("foreColor", "currentColor") && editor.innerHTML === "foobar";
  selection.collapse(editor.firstChild, 3);
  const linked = exec("foreColor", "black") && exec("createLink", "https://example.invalid/")
    && exec("insertText", "a") && value("foreColor") === "rgb(0, 0, 0)"
    && editor.querySelector("a font")?.textContent === "a" && editor.textContent === "fooabar";

  editor.textContent = "foobar";
  selection.collapse(editor.firstChild, 3);
  const linkStyle = exec("foreColor", "blue") && exec("underline")
    && exec("createLink", "https://example.invalid/") && exec("insertText", "a")
    && editor.querySelector("a")?.innerHTML === "a"
    && value("foreColor") === "rgb(0, 0, 255)" && document.queryCommandState("underline");
  return JSON.stringify({mixed, foreground, retainedRange, fontEvent, originalHighlight, highlighted, backgroundEvent, pending, typed, sides, invalid, rejected, linked, linkStyle});
})()
"##,
        )
        .expect("inline color editing probe should evaluate");
    assert_eq!(
        result,
        r#"{"mixed":true,"foreground":true,"retainedRange":true,"fontEvent":true,"originalHighlight":true,"highlighted":true,"backgroundEvent":true,"pending":true,"typed":true,"sides":true,"invalid":true,"rejected":true,"linked":true,"linkStyle":true}"#
    );
}

#[test]
fn exec_command_background_reuses_ancestor_color_without_repainting_other_text() {
    let mut vm = new_parsed_test_vm(
        "https://inline-color-editing.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("[contenteditable]");
  const selection = getSelection();
  const apply = (command, text, from, to) => {
    selection.setBaseAndExtent(text, to, text, from);
    const range = selection.getRangeAt(0);
    return document.execCommand(command, false, "#00ffff")
      && selection.getRangeAt(0) === range && selection.direction === "backward"
      && document.queryCommandValue(command) === "rgb(0, 255, 255)";
  };

  editor.innerHTML = '<span style="background-color: aqua">foo<span style="background-color: tan">bar</span>baz</span>';
  const outer = editor.firstChild;
  const partial = apply("hiliteColor", outer.querySelector("span").firstChild, 1, 2)
    && selection.toString() === "a"
    && outer.innerHTML === 'foo<span style="background-color: tan">b</span>a<span style="background-color: tan">r</span>baz';

  editor.innerHTML = '<p style="background-color: aqua"><span id="keep" style="font-weight: bold; background-color: tan">abc</span></p>';
  const retained = editor.querySelector("#keep");
  const attributes = apply("backColor", retained.firstChild, 0, 3)
    && selection.toString() === "abc" && editor.querySelector("#keep") === retained
    && retained.style.backgroundColor === "" && retained.style.fontWeight === "bold";

  editor.innerHTML = '<span style="background: aqua linear-gradient(red, blue)"><span style="background-color: tan">abc</span></span>';
  const inner = editor.querySelector("span span");
  const image = apply("hiliteColor", inner.firstChild, 0, 3)
    && inner.parentElement === editor.firstChild
    && getComputedStyle(inner).backgroundColor === "rgb(0, 255, 255)";

  return JSON.stringify({partial, attributes, image});
})()
"##,
        )
        .expect("background editing probe should evaluate");
    assert_eq!(result, r#"{"partial":true,"attributes":true,"image":true}"#);
}

#[test]
fn exec_command_forecolor_isolates_nested_runs_in_css_mode() {
    let mut vm = new_parsed_test_vm(
        "https://forecolor-nested.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const exec = (command, value) => document.execCommand(command, false, value);
  for (const css of [true, false]) {
    editor.innerHTML = '<font color="blue">ab<font color="brown">cd</font>ef</font>';
    const original = editor.innerHTML;
    const text = editor.firstChild.children[0].firstChild;
    selection.setBaseAndExtent(text, 2, text, 0);
    const range = selection.getRangeAt(0);
    exec("styleWithCSS", String(css));
    if (!exec("foreColor", "#0000ff") || selection.getRangeAt(0) !== range ||
        selection.direction !== "backward" || selection.toString() !== "cd" ||
        document.queryCommandValue("foreColor") !== "rgb(0, 0, 255)" ||
        document.queryCommandIndeterm("foreColor")) return "selection " + editor.innerHTML;
    const after = editor.innerHTML;
    if (css) {
      const [left, middle, right] = editor.children;
      if (editor.childNodes.length !== 3 || left.outerHTML !== '<font color="blue">ab</font>' ||
          middle.localName !== "span" || !middle.style.color || middle.textContent !== "cd" ||
          right.outerHTML !== '<font color="blue">ef</font>') return after;
    } else if (after !== '<font color="blue">abcdef</font>') return after;
    if (!exec("undo") || editor.innerHTML !== original || !exec("redo") ||
        editor.innerHTML !== after || selection.toString() !== "cd") return "history " + editor.innerHTML;
  }
  return "ok";
})()
"##,
        )
        .expect("a nested foreground color should respect the requested styling mode");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_forecolor_restores_partial_overrides_in_legacy_markup() {
    let mut vm = new_parsed_test_vm(
        "https://forecolor-override.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const exec = (name, value) => document.execCommand(name, false, value);
  for (const css of [false, true]) {
    exec("styleWithCSS", String(css));
    for (const [anchor, focus] of [[3, 1], [0, 2], [2, 1]]) {
      editor.innerHTML = '<span style="color:#00f">x<span style="color:brown">abc</span>y</span>';
      const original = editor.innerHTML;
      const outer = editor.firstChild;
      const text = outer.firstElementChild.firstChild;
      selection.setBaseAndExtent(text, anchor, text, focus);
      const range = selection.getRangeAt(0);
      const selected = selection.toString();
      const direction = selection.direction;
      if (!exec("foreColor", "blue") || selection.getRangeAt(0) !== range ||
          selection.direction !== direction || selection.toString() !== selected ||
          document.queryCommandValue("foreColor") !== "rgb(0, 0, 255)" ||
          document.queryCommandIndeterm("foreColor")) return "selection " + editor.innerHTML;
      const wrap = s => !s ? "" : css ? '<span style="color:brown">' + s + '</span>'
                                      : '<font color="#a52a2a">' + s + '</font>';
      const expected = "x" + wrap("abc".slice(0, Math.min(anchor, focus))) + selected +
                       wrap("abc".slice(Math.max(anchor, focus))) + "y";
      if (editor.firstChild !== outer || outer.innerHTML !== expected) return editor.innerHTML;
      const after = editor.innerHTML;
      if (!exec("undo") || editor.innerHTML !== original || !exec("redo") ||
          editor.innerHTML !== after || selection.toString() !== selected)
        return "history " + editor.innerHTML;
    }
  }
  exec("styleWithCSS", "false");
  for (const style of ["color:brown!important", "color:brown;font-style:italic",
                       "color:var(--ink, brown)", "color:rgba(165,42,42,.5)"]) {
    editor.innerHTML = '<span style="color:blue">x<span style="' + style + '">abc</span>y</span>';
    const outer = editor.firstChild;
    selection.setBaseAndExtent(outer.firstElementChild.firstChild, 1, outer.firstElementChild.firstChild, 3);
    if (!exec("foreColor", "blue") || outer.firstElementChild.localName !== "span" ||
        outer.firstElementChild.getAttribute("style") !== style) return "preserve " + editor.innerHTML;
  }
  return "ok";
})()
"##,
        )
        .expect("partial foreground color overrides should keep the unselected runs styled");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_forecolor_joins_compatible_runs_across_selection_boundaries() {
    let mut vm = new_parsed_test_vm(
        "https://forecolor-runs.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  function apply(left, right, css, expected) {
    editor.innerHTML = left + right;
    const original = editor.innerHTML;
    const first = editor.firstChild, last = editor.lastChild;
    selection.setBaseAndExtent(last.firstChild, 1, first.firstChild, 2);
    const range = selection.getRangeAt(0);
    document.execCommand("styleWithCSS", false, String(css));
    if (!document.execCommand("foreColor", false, "blue") ||
        selection.getRangeAt(0) !== range || selection.direction !== "backward" ||
        selection.toString() !== "ob" || document.queryCommandIndeterm("foreColor") ||
        document.queryCommandValue("foreColor") !== "rgb(0, 0, 255)" ||
        !expected(first, last)) {
      failures.push([css, original, editor.innerHTML, selection.toString()]);
      return;
    }
    const after = editor.innerHTML;
    if (!document.execCommand("undo") || editor.innerHTML !== original ||
        !document.execCommand("redo") || editor.innerHTML !== after || selection.toString() !== "ob")
      failures.push(["history", original, editor.innerHTML]);
  }
  const brown = '<span style="color:brown">foo</span>';
  const blue = '<span style="color:#0000ff">bar</span>';
  apply(brown, blue, true, (first, last) =>
    editor.children.length === 2 && editor.lastChild === last && last.textContent === "obar");
  apply('<span style="color: blue">foo</span>', '<span style="color:red">bar</span>', true,
    first => editor.children.length === 2 && editor.firstChild === first && first.textContent === "foob");
  apply(brown, blue, false, () =>
    editor.innerHTML === '<span style="color:brown">fo</span><font color="#0000ff">ob</font><span style="color:#0000ff">ar</span>');
  apply(brown, '<font color="blue">bar</font>', true, () =>
    editor.children.length === 3 && editor.children[1].localName === "span" &&
    editor.children[1].textContent === "ob" && editor.lastChild.outerHTML === '<font color="blue">ar</font>');
  for (const attrs of ['id="keep" style="color:blue"', 'style="color:blue!important"',
                       'style="color:blue;font-style:italic"', 'style="color:var(--ink, blue)"']) {
    apply(brown, '<span ' + attrs + '>bar</span>', true, (first, last) =>
      editor.lastChild === last && last.textContent === "bar" && editor.children[1].textContent === "o");
  }
  return JSON.stringify(failures);
})()
"##,
        )
        .expect("foreColor should format only the selected text across color boundaries");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_typing_reuses_the_wrapper_of_a_padding_break() {
    let mut vm = new_parsed_test_vm(
        "https://typing-placeholder.test/",
        "<!doctype html><div contenteditable></div><span contenteditable><br></span>",
    );
    let result = vm.eval(r##"
(() => {
  const box = document.querySelector("div");
  const host = document.querySelector("body > span");
  const selection = getSelection();
  const exec = (command, value = "") => document.execCommand(command, false, value);
  box.focus();
  for (const [html, css, commands, check] of [
    ['<font size="7"><br></font>', false, [["fontSize", "4"]],
      el => el.outerHTML === '<font size="4">a</font>'],
    ['<font id="x" style="font-size: 30px;" size="7"><br></font>', false,
      [["fontSize", "4"], ["foreColor", "red"], ["bold"]],
      el => el.id === "x" && el.size === "4" && el.color === "#ff0000" &&
        el.getAttribute("style") === "" && el.innerHTML === "<b>a</b>"],
    ['<span style="font-weight:bold"><br></span>', true, [["italic"]],
      el => el.style.fontWeight === "bold" && el.style.fontStyle === "italic" && el.innerHTML === "a"],
    ['<span style="font-weight:bold">x</span>', true, [["italic"]],
      el => !el.style.fontStyle && el.firstElementChild?.style.fontStyle === "italic" &&
        el.lastChild.data === "x"]
  ]) {
    box.innerHTML = html;
    const before = box.innerHTML;
    selection.collapse(box.firstChild, 0);
    if (!exec("styleWithCSS", String(css)) || !commands.every(args => exec(...args)) ||
        box.innerHTML !== before || !exec("insertText", "a")) return "commands";
    const after = box.innerHTML;
    if (!check(box.firstElementChild) || !selection.isCollapsed || selection.anchorOffset !== 1 ||
        selection.anchorNode.data !== "a") return after;
    if (!exec("undo") || box.innerHTML !== before || !exec("redo") || box.innerHTML !== after)
      return "history";
  }

  host.focus();
  selection.collapse(host, 0);
  exec("styleWithCSS", "true");
  if (!exec("italic") || !exec("insertText", "a") || host.hasAttribute("style") ||
      host.firstElementChild?.style.fontStyle !== "italic") return host.outerHTML;
  return "ok";
})()
"##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_typing_reuses_matching_legacy_tags_after_the_caret() {
    let mut vm = new_parsed_test_vm(
        "https://typing-adjacent-tags.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const exec = (command, value = "") => document.execCommand(command, false, value);
  box.focus();
  exec("styleWithCSS", "false");
  for (const [following, expected] of [
    ["<b>c</b>", "a<b><i>b</i>c</b>"],
    ["<b><i>c</i></b>", "a<b><i>bc</i></b>"],
    ["<i>c</i>", "a<b><i>b</i></b><i>c</i>"],
    ['<b id="keep">c</b>', 'a<b><i>b</i></b><b id="keep">c</b>'],
    ['<b contenteditable="false">c</b>', 'a<b><i>b</i></b><b contenteditable="false">c</b>']
  ]) {
    const before = "a" + following;
    box.innerHTML = before;
    const original = box.lastChild;
    const tail = original.querySelector("i") || original;
    const text = tail.firstChild;
    selection.collapse(box.firstChild, 1);
    if (!exec("bold") || !exec("italic") || !exec("insertText", "b")) return "commands";
    if (box.innerHTML !== expected || box.lastChild !== original || tail.lastChild !== text ||
        text.data !== "c" || !selection.isCollapsed || selection.anchorOffset !== 1 ||
        selection.anchorNode?.data !== "b") return following + " -> " + box.innerHTML;
    if (!exec("undo") || box.innerHTML !== before || !exec("redo") || box.innerHTML !== expected)
      return "history: " + following;
  }
  box.innerHTML = "a<b>c</b>";
  selection.collapse(box.firstChild, 1);
  exec("styleWithCSS", "true");
  if (!exec("bold") || !exec("insertText", "b") ||
      box.firstElementChild?.localName !== "span" || box.lastElementChild.outerHTML !== "<b>c</b>")
    return "CSS mode " + box.innerHTML;
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_typing_combines_pending_legacy_font_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://typing-legacy-font.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r##"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const exec = (command, value = "") => document.execCommand(command, false, value);
  const family = ["fontName", "monospace"], size = ["fontSize", "5"], color = ["foreColor", "#ff0000"];
  box.focus();
  for (const [commands, check] of [
    [[color, ["bold"], size, family],
      font => font.color === "#ff0000" && font.innerHTML === "<b>b</b>"],
    [[family, color, size, ["backColor", "#00dddd"]],
      font => font.color === "#ff0000" && font.firstElementChild?.style.backgroundColor === "rgb(0, 221, 221)"],
    [[size, family, ["foreColor", "rgba(0, 0, 255, 0.5)"]],
      font => !font.hasAttribute("color") && font.firstElementChild?.style.color === "rgba(0, 0, 255, 0.5)"]
  ]) {
    box.textContent = "ac";
    selection.collapse(box.firstChild, 1);
    exec("styleWithCSS", "false");
    if (!commands.every(args => exec(...args)) || box.innerHTML !== "ac" ||
        !exec("insertText", "b")) return "commands";
    const after = box.innerHTML;
    const font = box.firstElementChild;
    if (box.querySelectorAll("font").length !== 1 || font.localName !== "font" ||
        font.face !== "monospace" || font.size !== "5" || font.textContent !== "b" ||
        box.textContent !== "abc" || !selection.isCollapsed || !font.contains(selection.anchorNode) ||
        selection.anchorOffset !== 1 || !check(font)) return after;
    if (!exec("undo") || box.innerHTML !== "ac" || !exec("redo") || box.innerHTML !== after)
      return "history";
  }

  box.textContent = "ac";
  selection.collapse(box.firstChild, 1);
  exec("styleWithCSS", "true");
  if (![family, size, color].every(args => exec(...args)) || !exec("insertText", "b") ||
      box.querySelector("font") || document.queryCommandValue("fontSize") !== "5" ||
      document.queryCommandValue("foreColor") !== "rgb(255, 0, 0)") return box.innerHTML;
  return "ok";
})()
"##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_combines_legacy_font_attributes_and_reuses_inherited_color() {
    let mut vm = new_parsed_test_vm(
        "https://inline-font-editing.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("[contenteditable]");
  const selection = getSelection();
  document.execCommand("styleWithCSS", false, "false");
  const apply = (command, value, target, from, to) => {
    selection.setBaseAndExtent(target.firstChild, to, target.firstChild, from);
    const range = selection.getRangeAt(0);
    return document.execCommand(command, false, value)
      && selection.direction === "backward" && selection.getRangeAt(0) === range;
  };

  editor.innerHTML = '<font size="7" color="#ff0000" face="serif">abc</font>';
  const existing = editor.firstChild;
  const combined = apply("fontName", "monospace", existing, 0, 3)
    && editor.firstChild === existing && editor.querySelectorAll("font").length === 1
    && existing.face === "monospace" && existing.size === "7" && existing.color === "#ff0000"
    && selection.toString() === "abc" && document.queryCommandValue("fontName") === "monospace";

  editor.innerHTML = '<font color="blue">foo<font size="6" color="brown">bar</font>baz</font>';
  const outer = editor.firstChild;
  const applied = apply("foreColor", "#0000ff", outer.querySelector("font"), 1, 3);
  const [prefix, selected] = outer.children;
  const inherited = applied && outer.children.length === 2 && outer.color === "blue"
    && prefix.textContent === "b" && prefix.color === "brown" && prefix.size === "6"
    && selected.textContent === "ar" && selected.color === "" && selected.size === "6"
    && selection.toString() === "ar" && document.queryCommandValue("foreColor") === "rgb(0, 0, 255)";

  return JSON.stringify({combined, inherited});
})()
"##,
        )
        .expect("legacy font attributes should stay on their existing wrappers");
    assert_eq!(result, r#"{"combined":true,"inherited":true}"#);
}

#[test]
fn editing_commands_use_the_mode_of_the_outermost_continuous_editor() {
    let mut vm = new_parsed_test_vm(
        "https://editing-mode.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("div");
  const sel = getSelection();
  for (const outerRich of [true, false]) {
    editor.contentEditable = outerRich ? "true" : "plaintext-only";
    for (const separate of [false, true]) {
      const rich = separate ? !outerRich : outerRich;
      const child = '<div contenteditable="' + (outerRich ? "plaintext-only" : "true") + '">abc</div>';
      const setup = () => {
        editor.innerHTML = separate ? '<div contenteditable="false">' + child + '</div>' : child;
        const inner = editor.querySelector("div:not([contenteditable=false])");
        sel.setBaseAndExtent(inner.firstChild, 2, inner.firstChild, 1);
        return inner;
      };
      const label = [editor.contentEditable, separate].join("/");
      const target = setup();
      for (const command of ["bold", "createLink", "insertImage", "justifyRight", "indent"]) {
        if (document.queryCommandEnabled(command) !== rich) return label + " " + command;
      }
      if (document.execCommand("bold") !== rich ||
          target.innerHTML !== (rich ? "a<b>b</b>c" : "abc"))
        return label + " bold " + target.innerHTML;

      const insertion = setup();
      if (!document.execCommand("insertHTML", false, "<i>X</i>") ||
          insertion.innerHTML !== (rich ? "a<i>X</i>c" : "aXc"))
        return label + " insertHTML " + insertion.innerHTML;
    }
  }

  editor.contentEditable = "true";
  editor.innerHTML = 'AB<div contenteditable="plaintext-only">CD</div>EF';
  sel.setBaseAndExtent(editor.children[0].firstChild, 1, editor.firstChild, 1);
  if (!document.execCommand("bold") || sel.getRangeAt(0).toString() !== "BC" ||
      sel.direction !== "backward" ||
      editor.innerHTML !== 'A<b>B</b><div contenteditable="plaintext-only"><b>C</b>D</div>EF')
    return "mixed range " + editor.innerHTML;
  const markup = '<span>A<span contenteditable="plaintext-only">B</span>C</span>';
  editor.innerHTML = markup;
  sel.selectAllChildren(editor);
  if (!document.execCommand("createLink", false, "go") ||
      editor.innerHTML !== '<a href="go">' + markup + '</a>')
    return "link " + editor.innerHTML;
  return "ok";
})()
"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insertions_respect_selected_anchor_edges() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-anchor.test/",
        "<!doctype html><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  editor.focus();
  for (const [command, value, inserted] of [
    ["insertHTML", "x<b>y</b>z", "x<b>y</b>z"],
    ["insertImage", "img.svg", '<img src="img.svg">'],
    ["insertLineBreak", "", "<br>"],
  ]) {
    editor.textContent = "foobar";
    selection.collapse(editor.firstChild, 3);
    if (!document.execCommand("createLink", false, "link") ||
        !document.execCommand(command, false, value) ||
        editor.innerHTML !== "foo" + inserted + "bar" ||
        !selection.isCollapsed || !document.execCommand("insertText", false, "K") ||
        editor.innerHTML !== "foo" + inserted + "Kbar") {
      return command + " after createLink: " + editor.innerHTML;
    }

    const link = text => '<a href="old">' + text + '</a>';
    for (const [start, end, expected] of [
      [2, 0, inserted + link("c")],
      [1, 3, link("a") + inserted],
      [2, 1, link("a" + inserted + "c")],
    ]) {
      editor.innerHTML = "foo" + link("abc") + "bar";
      const anchor = editor.querySelector("a");
      selection.setBaseAndExtent(anchor.firstChild, start, anchor.firstChild, end);
      if (!document.execCommand(command, false, value) || !selection.isCollapsed ||
          editor.querySelector("a") !== anchor || editor.innerHTML !== "foo" + expected + "bar") {
        return command + " " + start + "-" + end + ": " + editor.innerHTML;
      }
      if (start === 2 && end === 0 &&
          (!document.execCommand("insertText", false, "K") ||
           editor.innerHTML !== "foo" + inserted + "K" + link("c") + "bar")) {
        return command + " before link: " + editor.innerHTML;
      }
    }
  }
  editor.innerHTML = '<a href="old">abc</a>';
  const label = editor.firstChild.firstChild;
  selection.setBaseAndExtent(label, 0, label, 3);
  if (!document.execCommand("insertHTML", false, "a &amp; b") ||
      editor.innerHTML !== '<a href="old">a &amp; b</a>') {
    return "plain text label: " + editor.innerHTML;
  }
  editor.innerHTML = '<a href="old"><b>abc</b></a>';
  const bold = editor.querySelector("b").firstChild;
  selection.setBaseAndExtent(bold, 0, bold, 3);
  if (!document.execCommand("insertHTML", false, "<i>xyz</i>") ||
      editor.innerHTML !== "<i>xyz</i>") {
    return "nested markup: " + editor.innerHTML;
  }
  // An anchor with no href does not establish link boundaries.
  editor.innerHTML = 'foo<a id="target">abc</a>bar';
  const target = editor.querySelector("a");
  selection.setBaseAndExtent(target.firstChild, 0, target.firstChild, 2);
  if (!document.execCommand("insertImage", false, "img.svg") ||
      target.innerHTML !== '<img src="img.svg">c') {
    return "named anchor: " + editor.innerHTML;
  }
  selection.setBaseAndExtent(target.lastChild, 0, target.lastChild, 1);
  if (!document.execCommand("insertLineBreak") || target.innerHTML !== '<img src="img.svg"><br>') {
    return "named anchor break: " + editor.innerHTML;
  }
  return "ok";
})()
"##,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insert_html_uses_the_native_editing_range() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-html.test/",
        "<!doctype html><div id='editor' contenteditable>ABC</div>",
    );

    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = document.getSelection();
  selection.setBaseAndExtent(editor.firstChild, 1, editor.firstChild, 2);
  for (const name of ["deleteContents", "insertNode", "createContextualFragment"]) {
    Range.prototype[name] = () => { throw new Error("execCommand called an author method"); };
  }
  const events = [];
  for (const type of ["beforeinput", "input"]) {
    editor.addEventListener(type, event => {
      events.push([type, event.inputType, event.data, event.isTrusted]);
    });
  }
  const inline = {
    enabled: document.queryCommandEnabled("insertHTML"),
    inserted: document.execCommand("insertHTML", false, "<style>i{font-weight:bold}</style><b>in</b><i>sert</i>"),
    html: editor.innerHTML,
    caret: selection.isCollapsed && selection.anchorNode === editor ? selection.anchorOffset : -1,
    events: events.slice(),
  };
  editor.innerHTML = '<p id="original"><b>ABC</b></p>';
  const text = editor.querySelector("b").firstChild;
  selection.setBaseAndExtent(text, 1, text, 2);
  const pastedParagraphs = document.execCommand("insertHTML", false, "<p>one</p><p>two</p>");
  const validParagraphs = editor.querySelector("p p") === null
    && editor.querySelectorAll("#original").length === 1 && editor.textContent === "AonetwoC";

  editor.innerHTML = 'A<span style="color:red">B</span>C';
  const styled = editor.querySelector("span").firstChild;
  selection.setBaseAndExtent(styled, 1, styled, 0);
  const replacedFormatting = document.execCommand("insertHTML", false, "<i>one</i>");
  const withoutEmptyWrapper = editor.innerHTML;

  editor.innerHTML = "<p><span><!--before--><br><!--after--></span></p>";
  selection.collapse(editor.firstChild, 1);
  const replacedPlaceholder = document.execCommand("insertHTML", false, "one");
  const filledLine = editor.innerHTML;

  const paragraph = document.createElement("p");
  paragraph.contentEditable = "true";
  paragraph.textContent = "ABC";
  editor.replaceWith(paragraph);
  selection.setBaseAndExtent(paragraph.firstChild, 1, paragraph.firstChild, 2);
  const insertedInHost = document.execCommand(
    "insertHTML", false, "<p><b>one</b></p><p><br></p><p class='second'><i>two</i></p>"
  );
  const preceding = document.createRange();
  preceding.selectNodeContents(paragraph);
  preceding.setEnd(selection.anchorNode, selection.anchorOffset);
  const paragraphHTML = paragraph.innerHTML;
  const caretText = preceding.toString();
  paragraph.textContent = "ABC";
  selection.setBaseAndExtent(paragraph.firstChild, 1, paragraph.firstChild, 2);
  const insertedBlankLine = document.execCommand("insertHTML", false, "<p><br></p>");
  const blankLine = paragraph.innerHTML;
  paragraph.textContent = "ABC";
  selection.setBaseAndExtent(paragraph.firstChild, 1, paragraph.firstChild, 2);
  const pastedPre = document.execCommand(
    "insertHTML", false, "<span class='format'><pre>  one\ntwo </pre></span>"
  );
  const preservedWhitespace = paragraph.querySelector(".format span")?.style.whiteSpace === "pre"
    && paragraph.textContent === "A  one\ntwo C";
  return JSON.stringify({
    inline, pastedParagraphs, validParagraphs, replacedFormatting, withoutEmptyWrapper,
    replacedPlaceholder, filledLine, insertedInHost, paragraphHTML, caretText,
    insertedBlankLine, blankLine, pastedPre, preservedWhitespace,
  });
})()
"##,
        )
        .expect("insertHTML should replace the current editing range");

    assert_eq!(
        result,
        concat!(
            r#"{"inline":{"enabled":true,"inserted":true,"html":"A<b>in</b><i>sert</i>C","caret":3,"events":[["input","",null,true]]},"pastedParagraphs":true,"validParagraphs":true,"#,
            r#""replacedFormatting":true,"withoutEmptyWrapper":"A<i>one</i>C","replacedPlaceholder":true,"filledLine":"<p><span><!--before-->one<!--after--></span></p>","#,
            r#""insertedInHost":true,"paragraphHTML":"A<b>one</b><br><br><span class=\"second\"><i>two</i></span>C","caretText":"Aonetwo","#,
            r#""insertedBlankLine":true,"blankLine":"A<br>C","pastedPre":true,"preservedWhitespace":true}"#,
        )
    );
}

#[test]
fn exec_command_insert_html_places_list_items_and_preserves_the_caret() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-list-html.test/",
        "<!doctype html><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = document.getSelection();
  let inputs = 0;
  editor.addEventListener("input", () => inputs++);
  const paste = (node, from, to, html, expected, parent, offset) => {
    selection.setBaseAndExtent(node, to, node, from);
    const before = inputs;
    if (!document.execCommand("insertHTML", false, html) || inputs !== before + 1
        || editor.innerHTML !== expected || !selection.isCollapsed
        || selection.anchorNode !== editor.querySelector(parent) || selection.anchorOffset !== offset) {
      throw new Error(editor.innerHTML + " at " + selection.anchorNode + ":" + selection.anchorOffset);
    }
  };

  editor.innerHTML = '<ul><li id="a"><b>ABC</b></li><li>D</li></ul>';
  paste(editor.querySelector("b").firstChild, 1, 2, "<li>X</li>",
        '<ul><li id="a"><b>A</b></li><li>X</li><li><b>C</b></li><li>D</li></ul>', "ul", 2);
  editor.innerHTML = "<dl><dt>ABC</dt></dl>";
  paste(editor.querySelector("dt").firstChild, 1, 2, "<dd>X</dd>",
        "<dl><dt>A</dt><dd>X</dd><dt>C</dt></dl>", "dl", 2);
  editor.innerHTML = "<ul><li>ABC</li></ul>";
  paste(editor.querySelector("li").firstChild, 1, 2, "<dt>X</dt><dd>Y</dd>",
        "<ul><li>A<dl><dt>X</dt><dd>Y</dd></dl>C</li></ul>", "dl", 2);

  editor.innerHTML = '<ul id="old"><li><br></li><li>Z</li></ul>';
  const list = editor.firstChild;
  paste(list.firstChild, 0, 0, '<ol><li id="new">X</li><li>Y</li></ol>',
        '<ul id="old"><li id="new">X</li><li>Y</li><li>Z</li></ul>', "ul", 2);
  if (list !== editor.firstChild) throw new Error("replaced the destination list");
  paste(list.lastChild.firstChild, 0, 1, "<p>Z</p>",
        '<ul id="old"><li id="new">X</li><li>Y</li><li><p>Z</p></li></ul>', "ul > li:last-child", 1);

  editor.innerHTML = "<div><ol><li>A</li><li>B</li><li>C</li></ol></div>";
  paste(editor.querySelector("ol"), 1, 2, "<p>X</p>",
        "<div><ol><li>A</li></ol><p>X</p><ol><li>C</li></ol></div>", "div", 2);
  document.execCommand("defaultParagraphSeparator", false, "p");
  editor.innerHTML = "<div>ABC</div>";
  paste(editor.firstChild.firstChild, 1, 2, '<li class="item"><b>X</b></li>',
        '<div>A<p class="item"><b>X</b></p>C</div>', "div", 2);
  return String(inputs);
})()
"##,
        )
        .expect("list paste should preserve the editor and collapse after the inserted contents");
    assert_eq!(result, "7");
}

#[test]
fn exec_command_insert_html_keeps_the_final_inline_run_as_the_typing_style() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-inline.test/",
        "<!doctype html><div contenteditable><i>ac</i></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("div");
  const selection = document.getSelection();
  const state = name => document.queryCommandState(name);
  const paste = html => document.execCommand("insertHTML", false, html);
  selection.collapse(editor.firstChild.firstChild, 1);
  paste("<s><u>b</u></s>");
  const first = editor.innerHTML === "<i>a</i><s><u>b</u></s><i>c</i>"
    && selection.anchorNode === editor && selection.anchorOffset === 2
    && state("strikeThrough") && state("underline") && !state("italic");

  selection.collapse(editor.lastChild.firstChild, 1);
  const reset = !state("strikeThrough") && !state("underline") && state("italic");
  paste('<font color="#0000ff" size="5"><sup>X</sup></font>');
  // The superscript makes the last text run smaller than its size-5 parent.
  const font = state("superscript") && !state("subscript")
    && document.queryCommandValue("fontSize") === "4"
    && document.queryCommandValue("foreColor") === "rgb(0, 0, 255)";

  editor.textContent = "";
  selection.collapse(editor, 0);
  paste("<i>X</i><b>Y</b>");
  const tail = state("bold") && !state("italic");
  document.execCommand("insertText", false, "Z");
  const typed = editor.textContent === "XYZ" && state("bold");
  editor.textContent = "";
  selection.collapse(editor, 0);
  paste("<b>X</b>Y");
  return JSON.stringify({first, reset, font, tail, typed, plain: !state("bold")});
})()
"##,
        )
        .expect("inserted text should contribute only its final inline formatting");
    assert_eq!(
        result,
        r#"{"first":true,"reset":true,"font":true,"tail":true,"typed":true,"plain":true}"#
    );
}

#[test]
fn exec_command_insert_html_preserves_the_line_after_a_single_break() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-fragment-break.test/",
        "<!doctype html><div><span contenteditable></span></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector('span');
  const selection = getSelection();
  const checks = [];
  const insert = (initial, offset, html) => {
    editor.innerHTML = initial;
    selection.collapse(editor, offset);
    const old = editor.firstChild;
    document.execCommand("insertHTML", false, html);
    return [editor.innerHTML, selection.isCollapsed && selection.focusNode === editor,
            selection.focusOffset, old?.isConnected ?? false];
  };
  checks.push(insert("<br>", 0, "<br>"));
  checks.push(insert("<br>", 1, "<br>"));
  checks.push(insert("x", 1, "<br>"));
  checks.push(insert("x", 0, "<br>"));
  checks.push(insert("", 0, "<br><br>"));
  checks.push(insert("", 0, "<br hidden>"));
  checks.push(insert("<br>", 0, "<b>x</b>"));
  editor.style.whiteSpace = "pre";
  checks.push(insert("\n", 0, "<br>"));
  document.execCommand("insertText", false, "Z");
  checks.push(editor.innerHTML);
  return JSON.stringify(checks);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::json!([
            ["<br><br>", true, 1, true],
            ["<br><br>", true, 1, true],
            ["x<br><br>", true, 2, true],
            ["<br>x", true, 1, true],
            ["<br><br>", true, 2, false],
            ["<br hidden=\"\">", true, 1, false],
            ["<b>x</b>", true, 1, false],
            ["<br><br>", true, 1, false],
            "<br>Z"
        ])
    );
}

#[test]
fn exec_command_insert_html_keeps_empty_lines_editable() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-html-lines.test/",
        "<!doctype html><div contenteditable><p>abc</p></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const block = document.querySelector("p");
  const selection = document.getSelection();
  const paste = html => document.execCommand("insertHTML", false, html);
  const checks = [];
  for (const html of [" ", "<!--comment-->"]) {
    block.textContent = "abc";
    selection.setBaseAndExtent(block.firstChild, 0, block.firstChild, 3);
    paste(html);
    // Range deletion may leave the original empty text node before the break.
    checks.push(block.innerHTML === html + "<br>" && selection.isCollapsed
      && selection.anchorNode === block && selection.anchorOffset === 1);
  }
  block.innerHTML = "<!--a--><span><br></span><!--b-->";
  selection.collapse(block, 1);
  paste("<!--x-->");
  checks.push(block.innerHTML === "<!--a--><!--x--><!--b--><br>" && selection.anchorOffset === 2);
  block.innerHTML = "<span><br></span><!--b-->";
  selection.collapse(block, 1);
  paste("<!--x-->");
  checks.push(block.innerHTML === "<span><!--x--><br></span><!--b-->" &&
    selection.anchorNode === block.firstChild && selection.anchorOffset === 1);
  for (const mode of ["pre", "pre-line"]) {
    block.style.whiteSpace = mode;
    block.textContent = "\n";
    selection.collapse(block.firstChild, 0);
    paste("X");
    checks.push(block.innerHTML === "X");
    block.textContent = "abc \n";
    selection.collapse(block.firstChild, 4);
    paste("X");
    paste("Y");
    checks.push(block.textContent === (mode === "pre" ? "abc XY\n" : "abcXY\n"));
  }
  return JSON.stringify(checks);
})()
"##,
        )
        .expect("insertHTML should preserve visible whitespace and replace line placeholders");
    assert_eq!(result, "[true,true,true,true,true,true,true,true]");
}

#[test]
fn exec_command_insert_html_restores_formatting_across_a_split_parent() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-split-parent.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("div");
  const selection = document.getSelection();
  const paste = html => document.execCommand("insertHTML", false, html);
  editor.innerHTML = '<nobr id="first">abc</nobr>';
  const text = editor.firstChild.firstChild;
  selection.setBaseAndExtent(text, 2, text, 1);
  paste("<nobr>X</nobr>");
  const siblings = editor.innerHTML === '<nobr id="first">a</nobr><nobr>X</nobr><nobr>c</nobr>'
    && selection.anchorNode === editor && selection.anchorOffset === 2;

  document.execCommand("styleWithCSS", false, "false");
  editor.innerHTML = "<font color=blue>ac</font>";
  selection.collapse(editor.firstChild.firstChild, 1);
  paste('<p>b</p><p style="color:red">red</p>');
  const inherited = editor.children[1].innerHTML === '<font color="#0000ff">b</font>'
    && editor.children[2].innerHTML === "red" && editor.textContent === "abredc"
    && selection.anchorNode === editor && selection.anchorOffset === 3;

  document.execCommand("styleWithCSS", false, "true");
  editor.innerHTML = '<span style="color:blue">c</span>';
  selection.collapse(editor.firstChild, 0);
  paste('<p>a<i>b</i><span contenteditable="false">fixed</span><br></p>');
  const p = editor.firstChild;
  const css = p.localName === "p" && p.firstChild.localName === "span"
    && getComputedStyle(p.firstChild).color === "rgb(0, 0, 255)"
    && p.firstChild.innerHTML === "a<i>b</i>"
    && p.children[1].textContent === "fixed" && p.lastChild.localName === "br";

  editor.innerHTML = '<font color="blue">ac</font>';
  selection.collapse(editor.firstChild.firstChild, 1);
  paste("<i>b</i>");
  const inline = editor.children[1].outerHTML === "<i>b</i>";
  return JSON.stringify({siblings, inherited, css, inline});
})()
"##,
        )
        .expect("pasting a fragment should split incompatible parents and preserve the caret");
    assert_eq!(
        result,
        r#"{"siblings":true,"inherited":true,"css":true,"inline":true}"#
    );
}

#[test]
fn exec_command_create_link_keeps_shared_inline_ancestors_outside_the_link() {
    let mut vm = new_storage_html_test_vm("https://create-link-inline-ancestors.test/");
    let result = vm.eval(
        r##"
        (() => {
          const host = document.createElement('div');
          host.contentEditable = 'true';
          document.body.append(host);
          host.focus();
          const selection = getSelection();
          const link = () => document.execCommand('createLink', false, '#new');
          host.innerHTML = '<strong><em>abc</em></strong>';
          const strong = host.firstChild, em = strong.firstChild, text = em.firstChild;
          selection.setBaseAndExtent(text, 3, text, 0);
          const linked = link() && host.firstChild === strong && strong.firstChild === em &&
            em.firstChild.getAttribute('href') === '#new' && em.firstChild.firstChild === text &&
            selection.anchorNode === text && selection.anchorOffset === 3 &&
            selection.focusNode === text && selection.focusOffset === 0;
          host.innerHTML = '<b><em>a</em><u>bc</u></b>';
          const bold = host.firstChild;
          selection.setBaseAndExtent(bold.firstChild.firstChild, 0, bold.lastChild.firstChild, 2);
          const shared = link() && host.firstChild === bold &&
            bold.innerHTML === '<a href="#new"><em>a</em><u>bc</u></a>' && selection.toString() === 'abc';
          host.innerHTML = '<b>abc</b>';
          selection.setBaseAndExtent(host, 0, host, 1);
          const explicit = link() && host.innerHTML === '<a href="#new"><b>abc</b></a>';
          return [linked, shared, explicit].join();
        })()
        "##,
    ).unwrap();
    assert_eq!(result, "true,true,true");
}

#[test]
fn exec_command_create_link_preserves_native_ranges_and_dispatches_input() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-link.test/",
        "<!doctype html><div contenteditable>foo bar baz</div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("div");
  const selection = document.getSelection();
  const events = [];
  editor.addEventListener("input", event => events.push([event.inputType, event.data]));
  selection.setBaseAndExtent(editor.firstChild, 7, editor.firstChild, 4);
  const range = selection.getRangeAt(0);
  const enabled = document.queryCommandEnabled("createLink");
  const applied = document.execCommand("createLink", false, "relative.html");
  const link = editor.querySelector("a");
  const backward = selection.anchorNode === link.firstChild
    && selection.focusNode === link.firstChild
    && selection.anchorOffset === 3 && selection.focusOffset === 0;
  const sameRange = selection.getRangeAt(0) === range;
  const linked = editor.innerHTML;
  const updated = document.execCommand("createLink", false, "#updated")
    && editor.querySelector("a") === link && link.getAttribute("href") === "#updated";

  editor.innerHTML = '<a href="#shared">left</a>middle<a href="#shared">right</a>';
  const shared = editor.firstChild;
  selection.selectAllChildren(editor);
  const merged = document.execCommand("createLink", false, "#shared")
    && editor.childNodes.length === 1 && editor.firstChild === shared
    && shared.textContent === "leftmiddleright" && selection.toString() === "leftmiddleright";

  editor.innerHTML = '<a name="saved"><b>foobarbaz</b></a>';
  const namedText = editor.firstChild.firstChild.firstChild;
  selection.setBaseAndExtent(namedText, 3, namedText, 6);
  const named = document.execCommand("createLink", false, "#named")
    && editor.querySelectorAll("a[href]").length === 1
    && editor.querySelector("a[href]").textContent === "bar"
    && editor.querySelector("a[name=saved]:not([href])").textContent === "foo"
    && selection.toString() === "bar";

  editor.textContent = "leftright";
  selection.collapse(editor.firstChild, 4);
  Range.prototype.insertNode = () => { throw new Error("author insertNode"); };
  const inserted = document.execCommand("createLink", false, "https://example.test/");
  return JSON.stringify({
    enabled, applied, backward, sameRange, linked, updated, merged, named, inserted,
    caretHTML: editor.innerHTML, selected: selection.toString(), events,
  });
})()
"##,
        )
        .expect("createLink should update the native selection");
    assert_eq!(
        result,
        concat!(
            r#"{"enabled":true,"applied":true,"backward":true,"sameRange":true,"linked":"foo <a href=\"relative.html\">bar</a> baz","#,
            r#""updated":true,"merged":true,"named":true,"inserted":true,"caretHTML":"left<a href=\"https://example.test/\">https://example.test/</a>right","#,
            r##""selected":"https://example.test/","events":[["insertLink","relative.html"],["insertLink","#updated"],["insertLink","#shared"],["insertLink","#named"],["insertLink","https://example.test/"]]}"##,
        )
    );
}

#[test]
fn exec_command_link_events_follow_the_selected_content_without_mutations() {
    let mut vm = new_parsed_test_vm(
        "https://link-selection-input.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  box.focus();
  const sel = getSelection(), events = [], failures = [];
  box.onbeforeinput = () => events.push("beforeinput");
  box.oninput = e => events.push([e.inputType, e.data, e.dataTransfer === null,
    e.target === box && e.isTrusted && e.bubbles && !e.cancelable]);
  box.innerHTML = '<a href="x">link</a>foo<b>bar</b>baz';
  const original = box.innerHTML, link = box.firstChild, bold = box.querySelector("b");

  function check(command, value, type, data) {
    const range = sel.getRangeAt(0), text = sel.toString();
    const {anchorNode, anchorOffset, focusNode, focusOffset} = sel;
    const ok = document.execCommand(command, false, value);
    const delivered = events.splice(0);
    if (!ok || JSON.stringify(delivered) !== JSON.stringify([[type, data, true, true]]) ||
        box.innerHTML !== original || box.firstChild !== link || sel.getRangeAt(0) !== range ||
        sel.toString() !== text || sel.anchorNode !== anchorNode || sel.anchorOffset !== anchorOffset ||
        sel.focusNode !== focusNode || sel.focusOffset !== focusOffset)
      failures.push([command, value, ok, delivered, box.innerHTML]);
  }
  sel.setBaseAndExtent(bold, 1, bold.firstChild, 0);
  check("unlink", "", "", null);
  check("unlink", "ignored", "", null);
  sel.setBaseAndExtent(link.nextSibling, 0, link.nextSibling, 2);
  check("unlink", "", "", null);
  sel.setBaseAndExtent(link.firstChild, 1, link.firstChild, 3);
  check("createLink", "x", "insertLink", "x");
  if (document.execCommand("undo") || events.length)
    failures.push(["history", events.splice(0)]);

  sel.collapse(bold.firstChild, 1);
  if (!document.execCommand("unlink") || events.length)
    failures.push(["caret", events.splice(0)]);
  for (const html of ["<span></span>", "<br>", '<span hidden="">hidden</span>',
                      '<span contenteditable="false">protected</span>']) {
    box.innerHTML = html;
    sel.selectAllChildren(box);
    document.execCommand("unlink");
    if (box.innerHTML !== html || events.length) failures.push([html, box.innerHTML, events.splice(0)]);
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("link command input on an unchanged selection");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_unlink_preserves_ranges_and_link_metadata() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-link.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("div");
  const selection = document.getSelection();
  const events = [];
  for (const type of ["beforeinput", "input"]) {
    editor.addEventListener(type, event => {
      events.push([event.type, event.inputType, event.data, event.dataTransfer]);
    });
  }
  editor.innerHTML = '<p><a href="#left"><b>left</b></a></p>'
    + '<span contenteditable="false"><a href="#protected">protected</a></span>'
    + '<p><a href="#right">right</a>tail</p>';
  const left = editor.querySelector("b");
  const rightParagraph = editor.lastChild;
  const right = rightParagraph.firstChild.firstChild;
  selection.setBaseAndExtent(rightParagraph, 1, left.firstChild, 1);
  const range = selection.getRangeAt(0);
  const supported = document.queryCommandSupported("unlink") && document.queryCommandEnabled("unlink");
  const applied = document.execCommand("unlink", false, {
    toString() { throw new Error("unlink did not need a value"); }
  });
  const unwrapped = editor.querySelectorAll("a").length === 1
    && editor.querySelector("a").getAttribute("href") === "#protected"
    && editor.firstChild.firstChild === left && rightParagraph.firstChild === right;
  const backward = selection.getRangeAt(0) === range
    && selection.anchorNode === rightParagraph && selection.anchorOffset === 1
    && selection.focusNode === left.firstChild && selection.focusOffset === 1
    && range.startContainer === left.firstChild && range.startOffset === 1
    && range.endContainer === rightParagraph && range.endOffset === 1
    && range.toString() === "eftprotectedright"
    && selection.toString() === "eft\n\nprotected\nright";

  editor.innerHTML = '<a id="saved" name="saved" href="#target" style="font-weight: bold">saved</a>';
  const named = editor.firstChild;
  selection.collapse(named.firstChild, 2);
  const keptMetadata = document.execCommand("unlink") && editor.firstChild === named
    && named.id === "saved" && named.name === "saved" && named.style.fontWeight === "bold"
    && !named.hasAttribute("href")
    && selection.isCollapsed && selection.anchorNode === named.firstChild && selection.anchorOffset === 2;
  const noOp = document.execCommand("unlink") && editor.firstChild === named && events.length === 2;

  editor.innerHTML = '<a href="#empty"></a>';
  selection.selectAllChildren(editor);
  const removedEmpty = document.execCommand("unlink") && !editor.hasChildNodes()
    && selection.isCollapsed && selection.anchorNode === editor && selection.anchorOffset === 0;

  editor.contentEditable = "plaintext-only";
  const disabled = !document.queryCommandEnabled("unlink") && !document.execCommand("unlink");
  return JSON.stringify({supported, applied, unwrapped, backward, keptMetadata, noOp, removedEmpty, disabled, events});
})()
"##,
        )
        .expect("unlink should unwrap selected links and preserve named anchors");
    assert_eq!(
        result,
        concat!(
            r#"{"supported":true,"applied":true,"unwrapped":true,"backward":true,"#,
            r#""keptMetadata":true,"noOp":true,"removedEmpty":true,"disabled":true,"#,
            r#""events":[["input","",null,null],["input","",null,null],["input","",null,null]]}"#,
        )
    );
}

#[test]
fn exec_command_unlink_separates_inline_formatting_from_link_attributes() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-unlink-format.test/",
        "<!doctype html><style>.bold {font-weight:bold}</style><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const css of [true, false]) {
    document.execCommand("styleWithCSS", false, String(css));
    for (const [attrs, expected] of [
      ['class="bold"', 'bar'],
      ['style="font-weight:bold"', css ? '<span style="font-weight: bold;">bar</span>' : '<b>bar</b>'],
      ['class="note" style="font-style:italic"', css ? '<span style="font-style: italic;">bar</span>' : '<i>bar</i>'],
      ['style="font-weight:bold !important"', '<span style="font-weight: bold !important;">bar</span>'],
      ['style="font-weight:bold; font-style:italic"', '<span style="font-weight: bold; font-style: italic;">bar</span>']
    ]) {
      for (const across of [false, true]) {
        box.innerHTML = 'foo<a href="test" ' + attrs + '>bar</a>baz';
        const before = box.innerHTML, anchor = box.querySelector("a"), text = anchor.firstChild;
        const live = document.createRange();
        live.setStart(text, 1);
        live.setEnd(text, 3);
        if (across)
          selection.selectAllChildren(box);
        else
          selection.setBaseAndExtent(text, 3, text, 0);
        const range = selection.getRangeAt(0);
        if (!document.execCommand("unlink") || box.innerHTML !== 'foo' + expected + 'baz' ||
            anchor.isConnected || !text.isConnected || live.toString() !== "ar" ||
            selection.getRangeAt(0) !== range || selection.toString() !== (across ? "foobarbaz" : "bar") ||
            !across && selection.direction !== "backward" ||
            !document.execCommand("undo") || box.innerHTML !== before ||
            !document.execCommand("redo") || box.innerHTML !== 'foo' + expected + 'baz')
          failures.push([css, attrs, across, box.innerHTML, selection.toString(), live.toString()]);
      }
    }
  }
  for (const [attrs, body] of [
    ['name="bookmark"', 'bar'],
    ['data-info="preserve" style="font-weight:bold"', 'bar'],
    ['style="font-style:italic"', '<p>bar</p>']
  ]) {
    box.innerHTML = '<a href="test" ' + attrs + '>' + body + '</a>';
    const link = box.firstChild;
    selection.selectAllChildren(link);
    if (!document.execCommand("unlink") || box.firstChild !== link ||
        link.hasAttribute("href") || box.innerHTML !== '<a ' + attrs + '>' + body + '</a>')
      failures.push([attrs, box.innerHTML]);
  }
  return JSON.stringify(failures);
})()
"#).expect("unlink formatted anchors");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_remove_format_keeps_the_empty_style_attribute_on_retained_elements() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-remove-format.test/",
        r#"<!doctype html><div contenteditable>hello<span contenteditable style="color:red">world</span></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("div");
  const span = editor.firstElementChild;
  const selection = getSelection();
  selection.selectAllChildren(span);
  const observer = new MutationObserver(() => {});
  observer.observe(span, {attributeFilter: ["style"], attributeOldValue: true});
  if (!document.execCommand("removeFormat")) return "command failed";
  const records = observer.takeRecords();
  observer.disconnect();
  if (records.length !== 1 || records[0].oldValue !== "color:red")
    return "style mutations: " + JSON.stringify(records.map(record => record.oldValue));
  if (span.getAttribute("style") !== "" || editor.firstElementChild !== span ||
      selection.toString() !== "world")
    return "selection: " + editor.innerHTML;
  if (!document.execCommand("undo") || span.style.color !== "red")
    return "undo: " + editor.innerHTML;
  if (!document.execCommand("redo") || span.getAttribute("style") !== "")
    return "redo: " + editor.innerHTML;

  editor.innerHTML = '<p style="font-weight:bold">abc</p>';
  const paragraph = editor.firstChild;
  selection.setBaseAndExtent(paragraph.firstChild, 1, paragraph.firstChild, 2);
  if (!document.execCommand("removeFormat") || paragraph.hasAttribute("style") ||
      paragraph.innerHTML !== "<b>a</b>b<b>c</b>")
    return "inherited style: " + editor.innerHTML;
  return "ok";
})()
"#,
        )
        .expect("removeFormat should preserve a selected element's style attribute");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_remove_format_keeps_unselected_formatting_and_selection_direction() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-format.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("div");
  const selection = document.getSelection();
  const events = [];
  editor.addEventListener("input", event =>
    events.push([event.inputType, event.target === editor, event.isTrusted, event.cancelable]));

  editor.innerHTML = '<p><b id="original"><i>abcd</i></b></p>';
  const original = editor.querySelector("b");
  const text = original.firstChild.firstChild;
  selection.setBaseAndExtent(text, 3, text, 1);
  const range = selection.getRangeAt(0);
  const supported = document.queryCommandSupported("removeFormat")
    && document.queryCommandEnabled("removeFormat");
  const applied = document.execCommand("ReMoVeFoRmAt");
  const split = editor.innerHTML === '<p><b id="original"><i>a</i></b>bc<b><i>d</i></b></p>'
    && editor.querySelector("b") === original;
  const selected = editor.firstChild.childNodes[1];
  const backward = selection.getRangeAt(0) === range && selection.toString() === "bc"
    && selection.anchorNode === selected && selection.anchorOffset === 2
    && selection.focusNode === selected && selection.focusOffset === 0;

  editor.innerHTML = '<a href="#target" style="font-weight: bold; color: red; border-width: 2px"><b>link</b></a>'
    + '<span contenteditable="false"><b>protected</b></span>';
  const link = editor.firstChild;
  const linkText = link.firstChild.firstChild;
  const protectedBold = editor.lastChild.firstChild;
  selection.selectAllChildren(editor);
  const keptLink = document.execCommand("removeFormat") && editor.firstChild === link
    && link.firstChild === linkText && link.getAttribute("href") === "#target"
    && link.style.color === "" && link.style.fontWeight === "" && link.style.borderTopWidth === "2px";
  const keptProtected = editor.lastChild.firstChild === protectedBold;
  selection.collapse(linkText, 2);
  const noOp = document.execCommand("removeFormat") && selection.anchorNode === linkText
    && selection.anchorOffset === 2 && events.length === 2;

  editor.innerHTML = '<p style="font-weight: bold !important; color: red; margin-left: 2px">foobarbaz</p>';
  const paragraph = editor.firstChild;
  selection.setBaseAndExtent(paragraph.firstChild, 3, paragraph.firstChild, 6);
  const keptBlock = document.execCommand("removeFormat") && editor.firstChild === paragraph
    && paragraph.style.fontWeight === "" && paragraph.style.color === ""
    && paragraph.style.marginLeft === "2px" && paragraph.childNodes.length === 3
    && selection.toString() === "bar" && paragraph.childNodes[1].data === "bar"
    && [paragraph.firstChild, paragraph.lastChild].every(node =>
      node.style.getPropertyPriority("font-weight") === "important" && node.style.color !== "");
  editor.contentEditable = "plaintext-only";
  const disabled = !document.queryCommandEnabled("removeFormat") && !document.execCommand("removeFormat");
  return JSON.stringify({supported, applied, split, backward, keptLink, keptProtected, noOp, keptBlock, disabled, events});
})()
"##,
        )
        .expect("removeFormat should clear the selected formatting and keep the same selection");
    assert_eq!(
        result,
        concat!(
            r#"{"supported":true,"applied":true,"split":true,"backward":true,"#,
            r#""keptLink":true,"keptProtected":true,"noOp":true,"keptBlock":true,"disabled":true,"#,
            r#""events":[["formatRemove",true,true,false],["formatRemove",true,true,false],["formatRemove",true,true,false]]}"#,
        )
    );
}

#[test]
fn exec_command_insert_horizontal_rule_splits_content_and_preserves_protected_nodes() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-rule.test/",
        "<!doctype html><div id='editor' contenteditable></div><textarea>abc</textarea>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  const events = [];
  for (const name of ["beforeinput", "input"]) {
    editor.addEventListener(name, event => {
      events.push([event.type, event.inputType, event.data, event.dataTransfer, event.isTrusted]);
    });
  }
  const insert = () => document.execCommand("insertHorizontalRule");
  editor.innerHTML = '<p id="original"><b id="inline">leftRight</b><i id="moved">!</i></p>';
  const moved = editor.querySelector("#moved");
  selection.collapse(editor.querySelector("b").firstChild, 4);
  const supported = document.queryCommandSupported("insertHorizontalRule");
  const enabled = document.queryCommandEnabled("insertHorizontalRule");
  const split = insert()
    && editor.innerHTML === '<p id="original"><b id="inline">left</b></p><hr><p><b>Right</b><i id="moved">!</i></p>'
    && editor.querySelector("#moved") === moved
    && selection.isCollapsed && selection.anchorNode === editor && selection.anchorOffset === 2;

  editor.innerHTML = 'loX<span contenteditable="false">hold</span>Yng';
  const island = editor.querySelector("span");
  selection.setBaseAndExtent(editor.lastChild, 1, editor.firstChild, 2);
  const protectedContent = insert()
    && editor.innerHTML === 'lo<hr><span contenteditable="false">hold</span>ng'
    && editor.querySelector("span") === island;

  editor.innerHTML = '<table><tr><td>foo</td><td>middle</td>'
    + '<td contenteditable="false">hold</td><td>bar</td></tr></table>';
  const [left, middle, protectedCell, right] = editor.querySelectorAll("td");
  selection.setBaseAndExtent(left.firstChild, 2, right.firstChild, 1);
  const cells = insert() && editor.querySelectorAll("td").length === 4
    && left.innerHTML === "fo<hr>" && right.innerHTML === "ar"
    && editor.contains(middle) && middle.textContent === ""
    && editor.contains(protectedCell) && protectedCell.textContent === "hold"
    && selection.anchorNode === left && selection.anchorOffset === left.childNodes.length;

  editor.contentEditable = "plaintext-only";
  selection.selectAllChildren(editor);
  const plaintext = !document.queryCommandEnabled("insertHorizontalRule") && !insert();
  const control = document.querySelector("textarea");
  control.focus();
  control.setSelectionRange(1, 2);
  const textarea = !document.queryCommandEnabled("insertHorizontalRule") && !insert()
    && control.value === "abc";
  return JSON.stringify({ supported, enabled, split, protectedContent, cells, plaintext, textarea, events });
})()
"##,
        )
        .expect("insertHorizontalRule should replace a rich selection with a native rule");
    assert_eq!(
        result,
        concat!(
            r#"{"supported":true,"enabled":true,"split":true,"protectedContent":true,"#,
            r#""cells":true,"plaintext":true,"textarea":true,"events":["#,
            r#"["input","insertHorizontalRule",null,null,true],"#,
            r#"["input","insertHorizontalRule",null,null,true],"#,
            r#"["input","insertHorizontalRule",null,null,true]]}"#,
        )
    );
}

#[test]
fn exec_command_insert_image_preserves_visible_spaces_at_the_split() {
    let mut vm = new_parsed_test_vm(
        "https://image-space-split.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  const space = "\u00a0";
  const run = space.repeat(4);
  host.focus();
  for (const command of ["insertImage", "insertHTML"]) {
    const value = command === "insertHTML" ? "<img>" : "data:,x";
    for (const [mode, before, selected, after, left, right] of [
      ["normal", "a" + run, "", run + "b", "a" + space + " " + space + space, run + "b"],
      ["normal", "a" + run, "x", "b", "a" + space + " " + space + space, "b"],
      ["normal", "a  ", "", " b", "a" + space, "b"],
      ["normal", "a", "", " b", "a", space + "b"],
      ["normal", "a ", "", "", "a", ""],
      ["normal", "  ", "", "b", "", "b"],
      ["pre-wrap", "a" + run, "", "  b", "a" + run, "  b"],
    ]) {
      host.style.whiteSpace = mode;
      host.textContent = before + selected + after;
      const text = host.firstChild;
      selection.setBaseAndExtent(text, before.length, text, before.length + selected.length);
      const changed = document.execCommand(command, false, value);
      const img = host.querySelector("img");
      if (!changed || !img || (img.previousSibling?.data ?? "") !== left ||
          (img.nextSibling?.data ?? "") !== right || !selection.isCollapsed ||
          selection.focusNode !== host || host.childNodes[selection.focusOffset - 1] !== img)
        throw new Error(JSON.stringify([command, mode, before, selected, after, host.innerHTML]));
    }
    host.style.whiteSpace = "normal";
    host.innerHTML = "<b>a&nbsp;&nbsp;&nbsp;</b>b";
    const kept = document.createRange();
    const text = host.firstChild.firstChild;
    kept.setStart(text, 2);
    kept.setEnd(text, 3);
    selection.collapse(host, 1);
    document.execCommand(command, false, value);
    if (text.data !== "a" + space + " " + space || kept.toString() !== " " ||
        kept.startOffset !== 2 || kept.endOffset !== 3)
      throw new Error(command + " moved the live range: " + host.innerHTML);
  }
})()
"#,
    )
    .expect("image insertion should preserve visible spaces and only rebalance the preceding text");
}

#[test]
fn exec_command_insert_image_uses_a_native_image_and_the_replacement_caret() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-image.test/path/",
        "<!doctype html><div id='editor' contenteditable></div><textarea>abc</textarea>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.getElementById("editor");
  const selection = getSelection();
  const command = "InSeRtImAgE";
  const events = [];
  for (const type of ["beforeinput", "input"]) {
    editor.addEventListener(type, event => events.push([
      event.type, event.inputType, event.data, event.dataTransfer,
      event.isTrusted, event.target === editor
    ]));
  }
  editor.innerHTML = '<p>left</p><p><b id="prefix">A😀B</b><i id="tail">tail</i></p>';
  const paragraph = editor.lastChild;
  const prefix = paragraph.firstChild;
  const tail = paragraph.lastChild;
  selection.collapse(prefix.firstChild, 3);
  const supported = document.queryCommandSupported(command);
  const enabled = document.queryCommandEnabled(command);
  const previous = editor.innerHTML;
  const empty = !document.execCommand(command, false, "") && editor.innerHTML === previous
    && selection.anchorNode === prefix.firstChild && selection.anchorOffset === 3;
  const source = '../literal"name&\ud800.png';
  Object.defineProperty(HTMLImageElement.prototype, "setAttribute", {
    configurable: true, value() { throw new Error("author method"); }
  });
  let inserted;
  try { inserted = document.execCommand(command, false, source); }
  finally { delete HTMLImageElement.prototype.setAttribute; }
  const image = paragraph.children[1];
  const native = inserted && image instanceof HTMLImageElement && image.getAttribute("src") === source
    && image.src === new URL(source, document.baseURI).href;
  const split = paragraph.firstChild === prefix && prefix.textContent === "A😀"
    && image.nextSibling.localName === "b" && image.nextSibling.textContent === "B"
    && image.nextSibling.id === "" && paragraph.lastChild === tail;
  const caret = selection.isCollapsed && selection.anchorNode === paragraph && selection.anchorOffset === 2;

  editor.innerHTML = "<p>fooX</p><p>Ybar</p>";
  selection.setBaseAndExtent(editor.lastChild.firstChild, 1, editor.firstChild.firstChild, 3);
  const joined = document.execCommand(command, false, "relative.png")
    && editor.innerHTML === '<p>foo<img src="relative.png">bar</p>'
    && selection.anchorNode === editor.firstChild && selection.anchorOffset === 2;

  const invalid = ["<svg><text>abc</text></svg>", '<script type="application/json">abc</script>']
    .every(markup => {
      editor.innerHTML = markup;
      const text = editor.querySelector("text, script").firstChild;
      selection.setBaseAndExtent(text, 1, text, 2);
      return !document.execCommand(command, false, "relative.png") && editor.innerHTML === markup
        && selection.anchorNode === text && selection.anchorOffset === 1
        && selection.focusNode === text && selection.focusOffset === 2;
    });
  editor.contentEditable = "plaintext-only";
  selection.selectAllChildren(editor);
  const plaintext = !document.queryCommandEnabled(command) && !document.execCommand(command, false, source);
  const control = document.querySelector("textarea");
  control.focus();
  control.setSelectionRange(1, 2);
  const textarea = !document.queryCommandEnabled(command) && !document.execCommand(command, false, source)
    && control.value === "abc" && control.selectionStart === 1 && control.selectionEnd === 2;
  return JSON.stringify({supported, enabled, empty, native, split, caret, joined, invalid, plaintext, textarea, events});
})()
"##,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            r#"{"supported":true,"enabled":true,"empty":true,"native":true,"split":true,"caret":true,"#,
            r#""joined":true,"invalid":true,"plaintext":true,"textarea":true,"events":["#,
            r#"["input","",null,null,true,true],["input","",null,null,true,true]]}"#,
        ),
    );
}

#[test]
fn exec_command_toggles_and_converts_lists_without_losing_selection() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-lists.test/",
        "<!doctype html><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  const ordered = "insertOrderedList";
  const unordered = "insertUnorderedList";
  const events = [];
  editor.addEventListener("input", event => {
    events.push([event.inputType, event.data, event.dataTransfer, event.isTrusted]);
  });
  editor.innerHTML = '<p>left</p><p id="chosen">middle</p><p>right</p>';
  const text = editor.querySelector("#chosen").firstChild;
  selection.setBaseAndExtent(text, 5, text, 1);
  const range = selection.getRangeAt(0);
  const inserted = document.execCommand(ordered)
    && editor.innerHTML === '<p>left</p><ol><li id="chosen">middle</li></ol><p>right</p>'
    && document.queryCommandState(ordered) && !document.queryCommandIndeterm(ordered);
  const item = editor.querySelector("#chosen");
  const converted = document.execCommand(unordered)
    && editor.innerHTML === '<p>left</p><ul><li id="chosen">middle</li></ul><p>right</p>'
    && editor.querySelector("#chosen") === item && document.queryCommandState(unordered);
  document.execCommand("defaultParagraphSeparator", false, "div");
  const removed = document.execCommand(unordered)
    && editor.innerHTML === '<p>left</p><div id="chosen">middle</div><p>right</p>'
    && !document.queryCommandState(unordered);
  const preserved = selection.getRangeAt(0) === range && selection.anchorNode === text
    && selection.focusNode === text && selection.anchorOffset === 5 && selection.focusOffset === 1;

  editor.innerHTML = '<ol><li>one</li></ol><p><span contenteditable="false">hold</span>two</p>'
    + '<ul><li>three</li></ul>';
  const protectedNode = editor.querySelector("span");
  selection.selectAllChildren(editor);
  const mixed = document.queryCommandIndeterm(ordered) && document.queryCommandIndeterm(unordered)
    && !document.queryCommandState(ordered) && !document.queryCommandState(unordered);
  const merged = document.execCommand(ordered) && document.queryCommandState(ordered)
    && editor.innerHTML === '<ol><li>one</li><li><span contenteditable="false">hold</span>two</li><li>three</li></ol>'
    && editor.querySelector("span") === protectedNode;
  const listEvents = events.slice();

  editor.innerHTML = '<ul><li>outer<ul id="nested"><li>inner</li></ul></li><li>last</li></ul>';
  const nested = editor.querySelector("#nested");
  selection.collapse(editor.querySelector("li").firstChild, 1);
  const untouchedSublist = document.execCommand(ordered)
    && editor.innerHTML === '<ol><li>outer<ul id="nested"><li>inner</li></ul></li></ol><ul><li>last</li></ul>'
    && editor.querySelector("#nested") === nested;

  editor.innerHTML = '<ol><li>before<ol><li id="chosen">middle</li><li>rest</li></ol>after</li><li>last</li></ol>';
  const innerText = editor.querySelector("#chosen").firstChild;
  selection.collapse(innerText, 2);
  const outdented = document.execCommand(ordered)
    && editor.innerHTML === '<ol><li>before</li><li id="chosen">middle<ol><li>rest</li></ol></li><li>after</li><li>last</li></ol>'
    && selection.anchorNode === innerText && selection.anchorOffset === 2;

  editor.innerHTML = '<ol><li>before<ol><li>middle</li></ol>after</li></ol>';
  const outerText = editor.querySelector("li").firstChild;
  const sublistText = editor.querySelector("ol ol li").firstChild;
  selection.setBaseAndExtent(sublistText, sublistText.length, outerText, 0);
  const nestedRange = selection.getRangeAt(0);
  const unlistedParent = document.execCommand(ordered)
    && editor.innerHTML === '<div>before</div><ol><li>middle</li><li>after</li></ol>'
    && document.queryCommandIndeterm(ordered) && !document.queryCommandState(ordered)
    && selection.getRangeAt(0) === nestedRange
    && selection.anchorNode === sublistText && selection.focusNode === outerText;

  editor.innerHTML = '<ol><li>before<ul><li>middle</li></ul>after</li></ol>';
  const prefix = editor.querySelector("li").firstChild;
  selection.setBaseAndExtent(prefix, 0, prefix, prefix.length);
  const excludedSublist = !document.queryCommandIndeterm(ordered) && !document.queryCommandState(ordered);

  editor.innerHTML = "";
  selection.collapse(editor, 0);
  const emptyRange = selection.getRangeAt(0);
  const empty = document.execCommand(ordered) && editor.innerHTML === '<ol><li><br></li></ol>'
    && selection.getRangeAt(0) === emptyRange && selection.isCollapsed
    && selection.anchorNode === editor.querySelector("li") && selection.anchorOffset === 0;

  editor.innerHTML = '<div contenteditable="true">'
    + '<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table></div>';
  const tableHost = editor.firstChild;
  const table = tableHost.firstChild;
  const [firstRow, lastRow] = table.rows;
  const cells = Array.from(table.querySelectorAll("td"));
  const cellText = cells.map(cell => cell.firstChild);
  selection.setBaseAndExtent(firstRow, 0, lastRow, 2);
  const rowLists = document.execCommand(ordered) && editor.firstChild === tableHost
    && tableHost.firstChild === table && cells.every((cell, index) =>
      cell.innerHTML === '<ol><li>' + cellText[index].data + '</li></ol>')
    && !document.queryCommandState(ordered);
  const unlistedCells = document.execCommand(ordered)
    && cells.every((cell, index) => cell.childNodes.length === 1 && cell.firstChild === cellText[index])
    && selection.anchorNode === firstRow && selection.anchorOffset === 0
    && selection.focusNode === lastRow && selection.focusOffset === 2;
  return JSON.stringify({
    inserted, converted, removed, preserved, mixed, merged, untouchedSublist, outdented,
    unlistedParent, excludedSublist, empty,
    rowLists, unlistedCells, events: listEvents
  });
})()
"##,
        )
        .expect("list commands should preserve selection and protected content");
    assert_eq!(
        result,
        concat!(
            r#"{"inserted":true,"converted":true,"removed":true,"preserved":true,"mixed":true,"merged":true,"#,
            r#""untouchedSublist":true,"outdented":true,"unlistedParent":true,"excludedSublist":true,"#,
            r#""empty":true,"rowLists":true,"unlistedCells":true,"events":["#,
            r#"["insertOrderedList",null,null,true],["insertUnorderedList",null,null,true],"#,
            r#"["insertUnorderedList",null,null,true],["insertOrderedList",null,null,true]]}"#,
        ),
    );
}

#[test]
fn exec_command_lists_exclude_a_paragraph_touched_only_at_its_start() {
    let mut vm = new_parsed_test_vm(
        "https://list-selection-end.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  for (const [command, tag] of [["insertUnorderedList", "ul"], ["insertOrderedList", "ol"]]) {
    const list = "<" + tag + "><li>abc</li><li>def</li></" + tag + ">";
    for (const tail of ["<div>ghi</div>", "<div><br></div>", "\n<p><b>ghi</b></p>"]) {
      const before = "<div>abc</div><div>def</div>" + tail;
      host.innerHTML = before;
      const first = host.firstChild.firstChild;
      const last = host.children[1].firstChild;
      const next = host.lastChild;
      const end = next.textContent ? next.querySelector("b")?.firstChild || next.firstChild : next;
      const backward = next.localName === "p";
      if (backward) selection.setBaseAndExtent(end, 0, first, 1);
      else selection.setBaseAndExtent(first, 1, end, 0);
      const range = selection.getRangeAt(0);
      if (!document.execCommand(command) || host.innerHTML !== list + tail || host.lastChild !== next ||
          selection.getRangeAt(0) !== range || range.endContainer !== last || range.endOffset !== 3 ||
          selection.anchorNode !== (backward ? last : first) ||
          range.toString() !== "bcdef" || selection.toString() !== "bc\ndef")
        return [command, tail, "list", host.innerHTML].join(" ");
      if (!document.execCommand("undo") || host.innerHTML !== before ||
          selection.getRangeAt(0).endOffset !== 0 || !host.lastChild.contains(selection.getRangeAt(0).endContainer))
        return [command, tail, "undo", host.innerHTML].join(" ");
      if (!document.execCommand("redo") || host.innerHTML !== list + tail ||
          selection.getRangeAt(0).toString() !== "bcdef" || selection.toString() !== "bc\ndef")
        return [command, tail, "redo", host.innerHTML].join(" ");
    }
    host.innerHTML = list + "<div>ghi</div>";
    const next = host.lastChild;
    selection.setBaseAndExtent(host.querySelector("li").firstChild, 0, next.firstChild, 0);
    if (!document.queryCommandState(command) || document.queryCommandIndeterm(command) ||
        !document.execCommand(command) || host.querySelector("li") || host.lastChild !== next)
      return [command, "toggle", host.innerHTML].join(" ");
    host.innerHTML = "<div>abc</div><div>def</div>";
    selection.setBaseAndExtent(host.firstChild.firstChild, 0, host.lastChild.firstChild, 1);
    if (!document.execCommand(command) || host.innerHTML !== list ||
        selection.getRangeAt(0).toString() !== "abcd" || selection.toString() !== "abc\nd")
      return [command, "partial", host.innerHTML].join(" ");
    host.innerHTML = "<div>abc</div><div>d<b>ef</b></div>";
    selection.setBaseAndExtent(host.firstChild.firstChild, 0, host.querySelector("b").firstChild, 0);
    if (!document.execCommand(command) || !host.querySelector(tag + " > li + li > b") ||
        selection.getRangeAt(0).toString() !== "abcd" || selection.toString() !== "abc\nd")
      return [command, "inline", host.innerHTML].join(" ");
  }
  return "ok";
})()
"#,
        )
        .expect("list command at a paragraph boundary");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_lists_keep_an_empty_div_and_its_placeholder() {
    let mut vm = new_parsed_test_vm(
        "https://empty-list-container.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  for (const [command, tag] of [["insertOrderedList", "ol"], ["insertUnorderedList", "ul"]]) {
    for (const content of ["", "<br>"]) {
      host.innerHTML = "<div>" + content + "</div>";
      host.focus();
      const block = host.firstChild;
      const br = block.firstChild;
      selection.collapse(block, 0);
      if (!document.execCommand(command) || host.firstChild !== block ||
          block.innerHTML !== "<" + tag + "><li><br></li></" + tag + ">")
        return [command, "block", host.innerHTML].join(" ");
      const item = block.firstChild.firstChild;
      if ((br && item.firstChild !== br) || !selection.isCollapsed ||
          selection.anchorNode !== item || selection.anchorOffset !== 0)
        return [command, "caret", host.innerHTML, selection.anchorNode?.nodeName, selection.anchorOffset].join(" ");
      if (!document.queryCommandState(command) || document.queryCommandIndeterm(command))
        return [command, "empty state", host.innerHTML].join(" ");
      if (!document.execCommand("insertText", false, "abc") || item.innerHTML !== "abc" ||
          !document.queryCommandState(command) || document.queryCommandIndeterm(command))
        return [command, "typing", host.innerHTML].join(" ");
      if (!document.execCommand(command) || host.querySelector("ol, ul") || host.textContent !== "abc")
        return [command, "toggle", host.innerHTML].join(" ");
    }
    const list = "<" + tag + "><li>before</li></" + tag + ">";
    host.innerHTML = list + "<div><br></div>";
    selection.collapse(host.lastChild, 0);
    if (!document.execCommand(command) || host.childNodes.length !== 1 ||
        host.firstChild.innerHTML !== "<li>before</li><li><br></li>")
      return [command, "merge", host.innerHTML].join(" ");
    host.innerHTML = "<p><br></p>";
    selection.collapse(host.firstChild, 0);
    if (!document.execCommand(command) || host.firstChild.localName !== tag)
      return [command, "paragraph", host.innerHTML].join(" ");
  }
  return "ok";
})()
"#).expect("list insertion on an empty line");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_lists_merge_across_collapsed_text_and_keep_its_ranges() {
    let mut vm = new_parsed_test_vm(
        "https://list-whitespace.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  for (const [command, tag] of [["insertOrderedList", "ol"], ["insertUnorderedList", "ul"]]) {
    const list = word => "<" + tag + "><li>" + word + "</li></" + tag + ">";
    for (const side of ["before", "after", "both"]) {
      const before = side !== "after", after = side !== "before";
      host.innerHTML = (before ? list("a") + " \n" : "") + "<p>text</p>" + (after ? "\t " + list("b") : "");
      const paragraph = host.querySelector("p");
      const kept = before ? host.firstChild : host.lastChild;
      const gap = before ? paragraph.previousSibling : paragraph.nextSibling;
      const tail = gap.splitText(1);
      const live = document.createRange();
      live.setStart(gap, 0);
      live.setEnd(tail, 1);
      const text = paragraph.firstChild;
      selection.setBaseAndExtent(text, 3, text, 1);
      const range = selection.getRangeAt(0);
      const items = (before ? "<li>a</li> \n" : "") + "<li>text</li>" + (after ? "\t <li>b</li>" : "");
      if (!document.execCommand(command) || host.firstChild !== kept || host.lastChild !== kept
          || kept.innerHTML !== items || gap.parentNode !== kept || tail.parentNode !== kept
          || live.startContainer !== gap || live.endContainer !== tail || live.toString() !== (before ? " \n" : "\t ")
          || selection.getRangeAt(0) !== range || selection.anchorNode !== text || selection.anchorOffset !== 3
          || selection.focusNode !== text || selection.focusOffset !== 1 || !document.queryCommandState(command))
        return command + " " + side + " " + host.innerHTML + " " + JSON.stringify(live.toString());
    }
    for (const [whiteSpace, gap] of [["normal", "&nbsp;"], ["normal", "x"], ["normal", "<br>"],
                                     ["pre", " "], ["pre-line", "\n"], ["break-spaces", "\t"]]) {
      host.style.whiteSpace = whiteSpace;
      host.innerHTML = list("a") + gap + "<p>text</p>";
      const separator = host.firstChild.nextSibling;
      selection.selectAllChildren(host.querySelector("p").firstChild);
      if (!document.execCommand(command) || host.querySelectorAll(tag).length !== 2
          || host.firstChild.nextSibling !== separator)
        return command + " " + whiteSpace + " " + host.innerHTML;
    }
    host.style.whiteSpace = "";
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_lists_continue_in_an_existing_styled_list() {
    let mut vm = new_parsed_test_vm(
        "https://continue-list.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("[contenteditable]");
  const selection = getSelection();
  host.focus();
  for (const [command, tag] of [["insertOrderedList", "ol"], ["insertUnorderedList", "ul"]]) {
    const list = '<' + tag + ' style="font-family: times; color: blue"><li>old</li></' + tag + '>';
    const line = '<span style="font-family: italic; color: green">new</span>';
    for (const prepend of [false, true]) {
      host.innerHTML = "<div><div>" + (prepend ? line + list : list + line) + "</div></div>";
      const original = host.innerHTML;
      const kept = host.querySelector(tag);
      const old = kept.firstChild;
      const span = host.querySelector("span");
      const text = span.firstChild;
      const live = document.createRange();
      live.selectNodeContents(text);
      selection.setBaseAndExtent(text, 3, text, 0);
      const range = selection.getRangeAt(0);
      if (!document.execCommand(command) || host.firstChild !== kept || host.lastChild !== kept ||
          kept.childNodes.length !== 2 || kept.children[Number(prepend)] !== old ||
          kept.children[Number(!prepend)].firstChild !== span || span.firstChild !== text ||
          kept.style.color !== "blue" || span.style.color !== "green" ||
          selection.getRangeAt(0) !== range || selection.anchorNode !== text || selection.anchorOffset !== 3 ||
          selection.focusNode !== text || selection.focusOffset !== 0 ||
          live.startContainer !== text || live.endContainer !== text || live.toString() !== "new")
        return command + " " + prepend + " " + host.innerHTML;
      const result = host.innerHTML;
      if (!document.execCommand("undo") || host.innerHTML !== original ||
          !document.execCommand("redo") || host.innerHTML !== result)
        return "history " + host.innerHTML;
    }

    host.innerHTML = '<div id="keep">' + list + 'new</div>';
    const wrapper = host.firstChild;
    const kept = wrapper.firstChild;
    const text = wrapper.lastChild;
    selection.collapse(text, 1);
    if (!document.execCommand(command) || host.firstChild !== wrapper || wrapper.firstChild !== kept ||
        wrapper.lastChild !== kept || kept.lastChild.firstChild !== text ||
        getComputedStyle(text.parentElement).color !== getComputedStyle(kept).color)
      return "inherit " + host.innerHTML;

    host.innerHTML = '<div>' + list + line + '</div><p>tail</p>';
    const block = host.firstChild;
    selection.selectAllChildren(host.querySelector("span"));
    if (!document.execCommand(command) || host.firstChild !== block || block.children.length !== 1 ||
        block.firstChild.children.length !== 2 || host.lastChild.textContent !== "tail")
      return "sibling " + host.innerHTML;

    host.innerHTML = list + line + '<' + tag + ' id="other"><li>end</li></' + tag + '>';
    const other = host.lastChild;
    selection.selectAllChildren(host.querySelector("span"));
    if (!document.execCommand(command) || host.children.length !== 2 || host.lastChild !== other ||
        other.innerHTML !== "<li>end</li>" || host.firstChild.children.length !== 2)
      return "other " + host.innerHTML;

    host.innerHTML = list + line;
    const locked = host.firstChild;
    locked.contentEditable = "false";
    selection.selectAllChildren(host.querySelector("span"));
    if (!document.execCommand(command) || host.firstChild !== locked || locked.childNodes.length !== 1 ||
        host.children.length !== 2 || host.lastChild.localName !== tag)
      return "locked " + host.innerHTML;
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_lists_use_first_paragraph_direction_for_markers() {
    let mut vm = new_parsed_test_vm(
        "https://list-direction.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, tag] of [["insertOrderedList", "ol"], ["insertUnorderedList", "ul"]]) {
    for (const [direction, endDirection, collapsed] of [
      ["rtl", "ltr", true],
      ["rtl", "rtl", false],
      ["rtl", "ltr", false],
      ["ltr", "rtl", false],
      ["auto", "rtl", false],
    ]) {
      const after = '<p dir="' + endDirection + '" title="last">def</p>';
      host.innerHTML = '<div id="first" class="keep" dir="' + direction + '">abc</div>' + after;
      const start = host.firstChild.firstChild;
      const end = host.lastChild.firstChild;
      const live = document.createRange();
      live.selectNodeContents(end);
      if (collapsed) selection.collapse(start, 1);
      else selection.setBaseAndExtent(end, 2, start, 1);
      const range = selection.getRangeAt(0);
      const expected = '<' + tag + ' dir="' + direction + '"><li id="first" class="keep">abc</li>' +
        (collapsed ? "" : '<li title="last">def</li>') + '</' + tag + '>' + (collapsed ? after : "");
      if (!document.execCommand(command) || host.innerHTML !== expected ||
          selection.getRangeAt(0) !== range || selection.focusNode !== start || selection.focusOffset !== 1 ||
          selection.anchorNode !== (collapsed ? start : end) || selection.anchorOffset !== (collapsed ? 1 : 2) ||
          live.startContainer !== end || live.endContainer !== end || live.toString() !== "def") {
        failures.push([command, direction, endDirection, collapsed, host.innerHTML, live.toString()]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_lists_convert_nested_items_at_the_selected_level() {
    let mut vm = new_parsed_test_vm(
        "https://convert-list.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, tag, old] of [["insertOrderedList", "ol", "ul"], ["insertUnorderedList", "ul", "ol"]]) {
    const list = content => "<" + tag + ">" + content + "</" + tag + ">";
    const source = content => "<" + old + ">" + content + "</" + old + ">";
    const first = "<li>one</li>", second = "<li>two</li>", last = "<li>end</li>";
    const nested = source("<li>one" + source(second) + "</li>" + last);
    for (const [markup, from, to, expected] of [
      [source("<li>one" + source(second + last) + "</li>"), "two", "two",
       source(first + list(second) + source(last))],
      [source("<li>one" + source(second) + "end</li>"), "two", "two",
       source(first + list(second) + last)],
      [nested, "one", "one", list("<li>one" + source(second) + "</li>") + source(last)],
      [nested, "one", "two", list("<li>one" + list(second) + "</li>") + source(last)],
      [nested, "one", "end", list(first + list(second) + last)],
      [nested, "two", "end", source(first) + list(list(second) + last)],
      [source(first + source(second) + last), "one", "two", list(first + list(second)) + source(last)],
    ]) {
      host.innerHTML = markup;
      const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
      const text = {};
      while (walker.nextNode()) text[walker.currentNode.data] = walker.currentNode;
      const live = document.createRange();
      live.selectNodeContents(text.two);
      selection.setBaseAndExtent(text[to], 2, text[from], 1);
      const range = selection.getRangeAt(0);
      if (!document.execCommand(command) || host.innerHTML !== expected ||
          selection.getRangeAt(0) !== range || selection.anchorNode !== text[to] ||
          selection.anchorOffset !== 2 || selection.focusNode !== text[from] || selection.focusOffset !== 1 ||
          live.startContainer !== text.two || live.endContainer !== text.two || live.toString() !== "two") {
        failures.push([command, from, to, host.innerHTML, selection.toString(), live.toString()]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_lists_unlist_selected_lines_around_nested_lists() {
    let mut vm = new_parsed_test_vm(
        "https://unlist.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  for (const [command, tag] of [["insertOrderedList", "ol"], ["insertUnorderedList", "ul"]]) {
    const list = content => "<" + tag + ">" + content + "</" + tag + ">";
    const one = "<li>one</li>", end = "<li>end</li>", sub = list("<li>sub</li>");
    const middle = list(one + "<li>two" + sub + "tail</li>" + end);
    for (const [markup, from, to, expected] of [
      [middle, "two", "two", list(one) + "<div>two</div>" + list(sub + "<li>tail</li>" + end)],
      [middle, "tail", "tail", list(one + "<li>two</li>" + sub) + "<div>tail</div>" + list(end)],
      [list("<li>one" + list("<li>two</li><li>sub</li>") + "</li>" + end),
       "two", "two", list(one + "<li>two</li>" + sub + end)],
      [list("<li>one" + sub + "</li>" + end), "one", "end", "<div>one</div>" + sub + "<div>end</div>"],
      [list(sub), "sub", "sub", sub],
    ]) {
      host.innerHTML = markup;
      const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
      const text = {};
      while (walker.nextNode()) text[walker.currentNode.data] = walker.currentNode;
      const live = document.createRange();
      live.setStart(text.sub, 1);
      live.setEnd(text.sub, 3);
      selection.setBaseAndExtent(text[to], text[to].length, text[from], 0);
      const range = selection.getRangeAt(0);
      if (!document.execCommand(command) || host.innerHTML !== expected ||
          selection.getRangeAt(0) !== range || selection.anchorNode !== text[to] ||
          selection.anchorOffset !== text[to].length || selection.focusNode !== text[from] ||
          selection.focusOffset !== 0 || live.startContainer !== text.sub || live.startOffset !== 1 ||
          live.endContainer !== text.sub || live.endOffset !== 3) {
        failures.push([command, from, to, host.innerHTML, selection.toString(), live.toString()]);
      }
    }
  }
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_lists_continue_at_the_indented_level() {
    let mut vm = new_parsed_test_vm(
        "https://list-indent.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  for (const [command, tag] of [["insertOrderedList", "ol"], ["insertUnorderedList", "ul"]]) {
    const list = content => "<" + tag + ">" + content + "</" + tag + ">";
    const first = "<li>one</li>", second = "<li>two</li>";
    for (const [prefix, quote, trailing, expected] of [
      [list(first), "<blockquote><p>two</p></blockquote>", "", list(first + list(second))],
      ["<p>one</p>", "<blockquote><p>two</p><p>end</p></blockquote>", "<blockquote><p>end</p></blockquote>", list(first + list(second))],
      [list(first), "<blockquote>two<br>end</blockquote>", "<blockquote>end</blockquote>", list(first + list(second))],
      [list("<li>one" + list("<li>sub</li>") + "</li>"), "<blockquote>two</blockquote>", "", list(first + list("<li>sub</li>" + second))],
      [list(first), '<div style="margin-left: 2em;">two</div>', "", list(first + list(second))],
    ]) {
      host.innerHTML = prefix + quote;
      const leading = host.firstChild;
      const wrapper = host.lastChild;
      const reuse = leading.querySelector(tag);
      const nestedRange = document.createRange();
      if (reuse) nestedRange.selectNodeContents(reuse.firstChild.firstChild);
      const text = wrapper.querySelector("p")?.firstChild || wrapper.firstChild;
      const live = document.createRange();
      live.setStart(text, 1);
      live.setEnd(text, 3);
      const start = leading.localName === "p" ? leading.firstChild : text;
      selection.setBaseAndExtent(text, 2, start, 1);
      const range = selection.getRangeAt(0);
      if (!document.execCommand(command) || host.innerHTML !== expected + trailing
          || (trailing && host.lastChild !== wrapper) || (reuse && (host.firstChild.lastChild !== reuse || nestedRange.toString() !== "sub"))
          || selection.getRangeAt(0) !== range || selection.anchorNode !== text || selection.anchorOffset !== 2
          || selection.focusNode !== start || selection.focusOffset !== 1 || live.toString() !== "wo"
          || !document.queryCommandState(command))
        return command + " " + quote + " " + host.innerHTML + " " + live.toString();
    }
    for (const prefix of [list(first), '<' + tag + ' contenteditable="false">' + first + "</" + tag + ">",
                          tag === "ol" ? "<ul>" + first + "</ul>" : "<ol>" + first + "</ol>"]) {
      const attr = prefix === list(first) ? ' cite="source"' : "";
      host.innerHTML = prefix + "<blockquote" + attr + ">two</blockquote>";
      const wrapper = host.lastChild;
      selection.selectAllChildren(wrapper.firstChild);
      if (!document.execCommand(command) || host.lastChild !== wrapper || wrapper.innerHTML !== list(second))
        return command + " preserved " + host.innerHTML;
    }
  }
  return "ok";
})()
"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_lists_split_inline_formatting_at_line_breaks() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-list-lines.test/",
        "<!doctype html><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  function cellWith(markup) {
    editor.innerHTML = "<table><tr><td>" + markup + "</td></tr></table>";
    return editor.querySelector("td");
  }

  let cell = cellWith('f<b id="bold"><em class="accent">s<br>d</em></b>f');
  const bold = cell.querySelector("#bold");
  const leading = cell.firstChild;
  const trailing = cell.lastChild;
  const d = bold.firstChild.lastChild;
  const retained = document.createRange();
  retained.selectNodeContents(d);
  selection.setBaseAndExtent(trailing, 1, leading, 0);
  const selectionRange = selection.getRangeAt(0);
  const complete = document.execCommand("insertOrderedList")
    && cell.innerHTML === '<ol><li>f<b id="bold"><em class="accent">s</em></b></li>'
      + '<li><b><em class="accent">d</em></b>f</li></ol>'
    && cell.querySelector("#bold") === bold
    && selection.getRangeAt(0) === selectionRange && selection.direction === "backward"
    && selection.anchorNode === trailing && selection.anchorOffset === 1
    && selection.focusNode === leading && selection.focusOffset === 0
    && retained.startContainer === d && retained.toString() === "d";

  cell = cellWith("f<b>s<br>d</b>f");
  let s = cell.querySelector("b").firstChild;
  selection.setBaseAndExtent(cell.firstChild, 0, s, 1);
  const firstLine = document.execCommand("insertUnorderedList")
    && cell.innerHTML === "<ul><li>f<b>s</b></li></ul><b>d</b>f"
    && selection.focusNode === s && selection.focusOffset === 1;

  cell = cellWith("f<b>s<br>d</b>f");
  const second = cell.querySelector("b").lastChild;
  selection.setBaseAndExtent(second, 0, cell.lastChild, 1);
  const secondLine = document.execCommand("insertOrderedList")
    && cell.innerHTML === "f<b>s</b><ol><li><b>d</b>f</li></ol>"
    && selection.anchorNode === second && selection.anchorOffset === 0;

  cell = cellWith('f<span style="display: inline-block"><b>s<br>d</b></span>f');
  const atomic = cell.querySelector("span");
  selection.selectAllChildren(cell);
  const atomicIntact = document.execCommand("insertOrderedList")
    && cell.querySelector("li > span") === atomic && atomic.innerHTML === "<b>s<br>d</b>";
  return JSON.stringify({ complete, firstLine, secondLine, atomicIntact });
})()
"##,
        )
        .expect("list commands should preserve formatting at inline line breaks");
    assert_eq!(
        result,
        r#"{"complete":true,"firstLine":true,"secondLine":true,"atomicIntact":true}"#,
    );
}

#[test]
fn exec_command_list_conversion_preserves_inherited_text_styles() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-list-styles.test/",
        "<!doctype html><style>ol.formatted { color: navy; font: italic bold 20px monospace; }</style><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  const properties = ["color", "font-family", "font-size", "font-style", "font-weight"];
  const values = node => {
    const style = getComputedStyle(node.parentElement);
    return JSON.stringify(properties.map(prop => style.getPropertyValue(prop)));
  };
  function convert(css) {
    document.execCommand("styleWithCSS", false, String(css));
    editor.innerHTML = '<ul style="color: blue"><li>first</li><li id="chosen">middle</li><li>last</li></ul>';
    const item = editor.querySelector("#chosen");
    const text = item.firstChild;
    const initial = values(text);
    const retained = document.createRange();
    retained.setStart(text, 1);
    retained.setEnd(text, 4);
    selection.setBaseAndExtent(text, 5, text, 1);
    const selectedRange = selection.getRangeAt(0);
    return document.execCommand("insertOrderedList")
      && item.parentElement.localName === "ol"
      && editor.children.length === 3
      && editor.firstElementChild.textContent === "first"
      && editor.lastElementChild.textContent === "last"
      && text.parentElement.localName === (css ? "span" : "font")
      && values(text) === initial
      && selection.getRangeAt(0) === selectedRange
      && selection.anchorNode === text && selection.anchorOffset === 5
      && retained.startContainer === text && retained.toString() === "idd";
  }
  const css = convert(true);
  const legacy = convert(false);
  document.execCommand("styleWithCSS", false, "true");
  editor.innerHTML = '<ol class="formatted"><li id="chosen">root <em>nested</em>'
    + '<span style="color: red" contenteditable="false">fixed</span></li><li>rest</li></ol>';
  const item = editor.querySelector("#chosen");
  const plain = item.firstChild;
  const nested = item.querySelector("em").firstChild;
  const fixed = item.querySelector("[contenteditable=false]");
  const retained = document.createRange();
  retained.selectNodeContents(nested);
  const original = [values(plain), values(nested)];
  selection.selectAllChildren(editor);
  const reversed = document.execCommand("insertUnorderedList")
    && editor.children.length === 1 && editor.firstElementChild.localName === "ul"
    && editor.firstElementChild.lastElementChild.textContent === "rest"
    && values(plain) === original[0] && values(nested) === original[1]
    && fixed.innerHTML === "fixed" && editor.querySelector("[contenteditable=false]") === fixed
    && retained.startContainer === nested && retained.toString() === "nested";
  return JSON.stringify({ css, legacy, reversed });
})()
"##,
        )
        .expect("list commands should preserve text formatting");
    assert_eq!(result, r#"{"css":true,"legacy":true,"reversed":true}"#);
}

#[test]
fn exec_command_format_block_preserves_native_selection_and_editing_structure() {
    let mut vm = new_parsed_test_vm(
        "https://format-block.test/",
        "<!doctype html><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  const command = "formatBlock";
  const apply = value => document.execCommand(command, false, value);
  const value = () => document.queryCommandValue(command);
  const events = [];
  editor.addEventListener("input", event => {
    events.push([event.inputType, event.data, event.dataTransfer, event.isTrusted]);
  });

  editor.innerHTML = '<h1><em>left<br>middle<br>right</em></h1>';
  const text = editor.querySelector("em").childNodes[2];
  selection.setBaseAndExtent(text, 5, text, 1);
  const range = selection.getRangeAt(0);
  const split = document.queryCommandSupported(command) && document.queryCommandEnabled(command)
    && value() === "h1" && apply("<P>") && value() === "p"
    && editor.innerHTML === '<h1><em>left</em></h1><p><em>middle</em></p><h1><em>right</em></h1>'
    && range === selection.getRangeAt(0) && selection.anchorNode === text
    && selection.focusNode === text && selection.anchorOffset === 5 && selection.focusOffset === 1;
  const input = JSON.stringify(events) === JSON.stringify([["", null, null, true]]);

  editor.innerHTML = '<h1>one</h1><p>two</p>';
  const first = editor.firstChild.firstChild;
  const last = editor.lastChild.firstChild;
  selection.setBaseAndExtent(first, 0, last, last.length);
  const mixed = value() === "" && document.queryCommandIndeterm(command)
    && apply("pre") && editor.innerHTML === '<pre>one<br>two</pre>'
    && value() === "pre" && !document.queryCommandIndeterm(command);

  editor.innerHTML = '<dl><dt>name</dt><dd>meaning</dd></dl>';
  const preserved = editor.querySelector("dd");
  selection.collapse(editor.querySelector("dt").firstChild, 1);
  const definition = apply("p") && editor.innerHTML === '<p>name</p><dl><dd>meaning</dd></dl>'
    && editor.querySelector("dd") === preserved;

  editor.innerHTML = '<div contenteditable="false"><dl contenteditable="true"><dt>name</dt><dd>meaning</dd></dl></div>';
  const listHost = editor.querySelector("dl");
  const term = listHost.firstChild;
  selection.collapse(term.firstChild, 1);
  const definitionHost = apply("p") && listHost.firstChild === term
    && listHost.innerHTML === '<dt><p>name</p></dt><dd>meaning</dd>';

  editor.innerHTML = '<ol><li><span contenteditable="false">keep</span> and edit</li></ol>';
  const item = editor.querySelector("li");
  const protectedNode = item.firstChild;
  selection.collapse(item.lastChild, 2);
  const list = apply("div") && item.innerHTML === '<div><span contenteditable="false">keep</span> and edit</div>'
    && item.firstChild.firstChild === protectedNode;

  editor.innerHTML = '<table><tbody><tr><td>A</td><td>B</td><td>C</td></tr></tbody></table>';
  const row = editor.querySelector("tr");
  const cellText = row.cells[1].firstChild;
  selection.setBaseAndExtent(row, 1, row, 2);
  const table = apply("<h2>") && row.cells[0].innerHTML === 'A' && row.cells[2].innerHTML === 'C'
    && row.cells[1].innerHTML === '<h2>B</h2>' && row.cells[1].firstChild.firstChild === cellText
    && selection.anchorNode === row && selection.anchorOffset === 1
    && selection.focusNode === row && selection.focusOffset === 2
    && !apply("<script>");
  return JSON.stringify({split, input, mixed, definition, definitionHost, list, table});
})()
"##,
        )
        .expect("formatBlock should preserve native text, ranges and structural containers");
    assert_eq!(
        result,
        concat!(
            r#"{"split":true,"input":true,"mixed":true,"definition":true,"#,
            r#""definitionHost":true,"list":true,"table":true}"#,
        ),
    );
}

#[test]
fn exec_command_justify_preserves_selection_and_unrelated_styles() {
    let mut vm = new_parsed_test_vm(
        "https://justify.test/",
        "<!doctype html><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  const events = [];
  editor.addEventListener("input", event => {
    events.push([event.inputType, event.data, event.dataTransfer, event.isTrusted]);
  });

  editor.innerHTML = '<center id="legacy" style="color: red; text-align: center"><p>alpha</p></center>' +
                     '<div dir="rtl">bravo</div><p>untouched</p>';
  const first = editor.querySelector("p").firstChild;
  const last = editor.querySelector("[dir]").firstChild;
  const untouched = editor.lastChild;
  const color = document.querySelector("#legacy").style.color;
  selection.setBaseAndExtent(last, 3, first, 1);
  const range = selection.getRangeAt(0);
  const mixed = document.queryCommandSupported("justifyFull")
    && document.queryCommandEnabled("justifyFull")
    && document.queryCommandValue("justifyFull") === "center"
    && document.queryCommandIndeterm("justifyCenter")
    && document.queryCommandIndeterm("justifyRight")
    && !document.queryCommandIndeterm("justifyLeft");
  const applied = document.execCommand("justifyFull");
  const legacy = document.querySelector("#legacy");
  const styles = legacy.localName === "div" && legacy.style.color === color
    && legacy.style.textAlign === "" && legacy.parentElement.style.textAlign === "justify"
    && editor.lastChild === untouched && document.queryCommandState("justifyFull")
    && document.queryCommandValue("justifyRight") === "justify";
  const preserved = selection.getRangeAt(0) === range && selection.anchorNode === last
    && selection.anchorOffset === 3 && selection.focusNode === first && selection.focusOffset === 1
    && selection.direction === "backward";

  editor.innerHTML = '<table><tr><td>A</td><td>B</td><td>C</td></tr></table>';
  const row = editor.querySelector("tr");
  const text = row.cells[1].firstChild;
  selection.setBaseAndExtent(row, 1, row, 2);
  const cells = document.execCommand("justifyCenter") && row.cells[0].innerHTML === "A"
    && row.cells[2].innerHTML === "C" && row.cells[1].firstChild.style.textAlign === "center"
    && row.cells[1].firstChild.firstChild === text && selection.anchorNode === row
    && selection.anchorOffset === 1 && selection.focusNode === row && selection.focusOffset === 2;

  editor.contentEditable = "plaintext-only";
  editor.innerHTML = '<div contenteditable="true">text</div>';
  selection.collapse(editor.firstChild.firstChild, 1);
  const disabled = !document.queryCommandEnabled("justifyRight")
    && !document.execCommand("justifyRight") && editor.firstChild.innerHTML === "text";
  const input = JSON.stringify(events) === JSON.stringify([
    ["formatJustifyFull", null, null, true], ["formatJustifyCenter", null, null, true],
  ]);
  return JSON.stringify({mixed, applied, styles, preserved, cells, disabled, input});
})()
"##,
        )
        .expect("justify commands should preserve native ranges, CSS and table structure");
    assert_eq!(
        result,
        r#"{"mixed":true,"applied":true,"styles":true,"preserved":true,"cells":true,"disabled":true,"input":true}"#,
    );
}

#[test]
fn exec_commands_realign_and_clear_block_formatting_without_moving_the_selection() {
    let mut vm = new_parsed_test_vm(
        "https://editing-alignment.test/",
        "<!doctype html><div id='editor' contenteditable>abc</div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  const text = editor.firstChild;
  const events = [];
  editor.addEventListener("input", event => events.push(event.inputType));
  selection.setBaseAndExtent(text, 2, text, 1);
  const range = selection.getRangeAt(0);

  document.execCommand("justifyRight");
  const block = editor.firstChild;
  const aligned = document.execCommand("justifyLeft")
    && editor.firstChild === block
    && block.firstChild === text
    && block.style.textAlign === "left";
  const cleared = document.execCommand("removeFormat")
    && editor.firstChild === block
    && editor.innerHTML === '<div style="">abc</div>';
  const preserved = selection.getRangeAt(0) === range && selection.anchorNode === text
    && selection.anchorOffset === 2 && selection.focusNode === text && selection.focusOffset === 1;
  const input = events.join("|") === "formatJustifyRight|formatJustifyLeft|formatRemove";
  return JSON.stringify({aligned, cleared, preserved, input});
})()
"##,
        )
        .expect("editing block alignment should preserve the selected text");
    assert_eq!(
        result,
        r#"{"aligned":true,"cleared":true,"preserved":true,"input":true}"#
    );
}

#[test]
fn exec_command_indentation_preserves_one_editing_range_and_list_items() {
    let mut vm = new_parsed_test_vm(
        "https://editing.test/",
        "<!doctype html><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  const events = [];
  for (const type of ["beforeinput", "input"]) {
    editor.addEventListener(type, event => events.push([
      type, event.inputType, event.isTrusted,
    ]));
  }

  editor.innerHTML = "<p>alpha</p><p>bravo</p><p>untouched</p>";
  const [first, last, untouched] = editor.children;
  const anchor = last.firstChild;
  const focus = first.firstChild;
  selection.setBaseAndExtent(anchor, 3, focus, 1);
  const range = selection.getRangeAt(0);
  const supported = document.queryCommandSupported("InDeNt")
    && document.queryCommandEnabled("outdent");
  const indented = document.execCommand("indent") && editor.firstChild.localName === "blockquote"
    && first.parentNode === last.parentNode && untouched.parentNode === editor;
  const restored = document.execCommand("outdent")
    && first.parentNode === editor && first.nextSibling === last && last.nextSibling === untouched;
  const preserved = selection.getRangeAt(0) === range && selection.anchorNode === anchor
    && selection.anchorOffset === 3 && selection.focusNode === focus
    && selection.focusOffset === 1 && selection.direction === "backward";

  editor.innerHTML = "<ol><li>alpha</li><li>bravo</li><li>charlie</li></ol>";
  const list = editor.firstChild;
  const item = list.children[1];
  selection.collapse(item.firstChild, 2);
  const nested = document.execCommand("indent") && item.parentNode.localName === "ol"
    && item.parentNode.parentNode === list;
  const promoted = document.execCommand("outdent") && list.children[1] === item
    && selection.anchorNode === item.firstChild && selection.anchorOffset === 2;

  editor.innerHTML = "<ol><li>lead<ol><li>nested</li></ol>tail</li></ol>";
  const outerList = editor.firstChild;
  const outerItem = outerList.firstChild;
  const innerList = outerItem.firstElementChild;
  const tail = outerItem.lastChild;
  selection.setBaseAndExtent(tail, 0, tail, 4);
  const trailing = document.execCommand("indent") && outerItem.parentElement.localName === "ol"
    && outerItem.parentElement.parentNode === outerList && outerList.parentNode === editor
    && innerList.parentNode === outerItem && selection.anchorNode === tail;

  editor.innerHTML = '<blockquote id="quote" dir="ltr" style="margin-left: 2em; color: blue">'
    + "<p>alpha</p><p>bravo</p></blockquote>";
  const paragraph = editor.querySelector("p");
  const color = editor.firstChild.style.color;
  selection.collapse(paragraph.firstChild, 2);
  const cleared = document.execCommand("outdent") && editor.firstChild.localName === "div"
    && editor.firstChild.id === "quote" && editor.firstChild.style.color === color
    && editor.firstChild.style.marginLeft === "" && !editor.firstChild.hasAttribute("dir")
    && editor.firstChild.firstChild === paragraph && paragraph.nextSibling.localName === "blockquote";

  editor.contentEditable = "plaintext-only";
  editor.innerHTML = '<div contenteditable="true">text</div>';
  selection.collapse(editor.firstChild.firstChild, 1);
  const disabled = !document.queryCommandEnabled("indent") && !document.execCommand("indent");
  const input = JSON.stringify(events) === JSON.stringify([
    ["input", "formatIndent", true], ["input", "formatOutdent", true],
    ["input", "formatIndent", true], ["input", "formatOutdent", true],
    ["input", "formatIndent", true], ["input", "formatOutdent", true],
  ]);
  return JSON.stringify({supported, indented, restored, preserved, nested, promoted, trailing, cleared, disabled, input});
})()
"##,
        )
        .expect("indentation commands should preserve selected nodes and author styles");
    assert_eq!(
        result,
        r#"{"supported":true,"indented":true,"restored":true,"preserved":true,"nested":true,"promoted":true,"trailing":true,"cleared":true,"disabled":true,"input":true}"#,
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_backspace_joins_the_first_list_item_to_preceding_inline_text() {
    let mut vm = new_parsed_test_vm(
        "https://join-first-list-item.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        const events = [];
        host.focus();
        function prepare(html, offset) {
            events.length = 0;
            host.innerHTML = "<div>" + html + "</div>";
            getSelection().collapse(host.querySelector("li").firstChild, offset);
        }
        function cancelOnce() {
            host.addEventListener("beforeinput", e => e.preventDefault(), { once: true });
        }
        host.onbeforeinput = e => {
            const [r] = e.getTargetRanges();
            events.push([r.startContainer.data, r.startOffset, r.endContainer.data, r.endOffset].join("/"));
        };
        host.oninput = e => events.push(e.inputType);
        "#,
    ).unwrap();
    let mut backspace = |setup: &str| {
        vm.eval(setup).unwrap();
        vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
            .unwrap();
        vm.eval("getSelection().isCollapsed && [...events, host.firstChild.innerHTML].join('|')")
            .unwrap()
    };
    assert_eq!(
        backspace("prepare('a😀<ol><li>bc</li><li>de</li></ol>f', 0)"),
        "a😀/3/bc/0|deleteContentBackward|a😀bc<ol><li>de</li></ol>f"
    );
    for offset in [0, 1] {
        assert_eq!(
            backspace(&format!(
                "prepare('abc  <ul><li> def </li></ul>  ghi', {offset})"
            )),
            "abc  /3/ def /1|deleteContentBackward|abcdefghi"
        );
    }
    assert_eq!(
        backspace("prepare('<b>ab</b><ul><li>cd</li></ul>', 0); cancelOnce()"),
        "ab/2/cd/0|<b>ab</b><ul><li>cd</li></ul>"
    );
    for prefix in [
        r#"<b contenteditable="false">ab</b>"#,
        r#"<b inert="">ab</b>"#,
        r#"<span hidden=""><i>ab</i></span>"#,
        r#"<span style="visibility:hidden">ab</span>"#,
    ] {
        let html = format!("{prefix}<ul><li>cd</li></ul>");
        assert_eq!(
            backspace(&format!("prepare('{html}', 0); cancelOnce()")),
            format!("cd/0/cd/0|{html}")
        );
    }
    assert_eq!(
        backspace(
            "prepare('ab<ul><li>cd</li></ul>', 0); host.addEventListener('beforeinput', () => getSelection().collapse(host.querySelector('li').firstChild, 1), { once: true })"
        ),
        "ab/2/cd/0|deleteContentBackward|ab<ul><li>d</li></ul>"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_editing_joins_inline_text_after_the_last_list_item() {
    let mut vm = new_parsed_test_vm(
        "https://join-last-list-item.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        const sel = getSelection();
        function prepare(html, index) {
          editor.innerHTML = "<div>" + html + "</div>";
          const prefix = editor.firstChild.firstChild;
          const item = editor.querySelectorAll("li")[index].firstChild;
          sel.setBaseAndExtent(item, 0, prefix, prefix.length);
        }
    "#,
    )
    .unwrap();
    for (key, html, index, expected) in [
        ("Delete", "abc<ul><li>def</li></ul>ghi", 0, "abcdefghi"),
        (
            "Backspace",
            "abc  <ol><li> def </li></ol>  ghi",
            0,
            "abcdefghi",
        ),
        (
            "x",
            "abc<ul><li>def</li><li>ghi</li></ul>jkl",
            1,
            "abcxghijkl",
        ),
        ("x", "abc  <ul><li> def </li></ul>  ghi", 0, "abcxdefghi"),
        (
            "Delete",
            "abc<ul><li>def&nbsp;</li></ul>ghi",
            0,
            "abcdef&nbsp;ghi",
        ),
        (
            "Delete",
            "abc<ul><li>def</li><li>ghi</li></ul>jkl",
            0,
            "abcdef<ul><li>ghi</li></ul>jkl",
        ),
    ] {
        vm.eval(&format!("prepare('{html}', {index})")).unwrap();
        let (code, text) = if key == "x" { ("KeyX", "x") } else { (key, "") };
        vm.dispatch_key_event("keydown", key, code, text, 0, false, !text.is_empty())
            .unwrap();
        assert_eq!(
            vm.eval("sel.isCollapsed && editor.innerHTML").unwrap(),
            format!("<div>{expected}</div>"),
            "{key} at {html}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn typing_across_nested_blocks_joins_only_the_selected_line() {
    let mut vm = new_parsed_test_vm(
        "https://typing-nested-blocks.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        const sel = getSelection();
        function prepare(html, left, right, start, end) {
          editor.innerHTML = "<div>" + html + "</div>";
          const walker = document.createTreeWalker(editor, NodeFilter.SHOW_TEXT);
          const nodes = [];
          while (walker.nextNode()) nodes.push(walker.currentNode);
          sel.setBaseAndExtent(nodes[right], end, nodes[left], start);
        }
    "#,
    )
    .unwrap();
    for (setup, expected) in [
        (
            "prepare('abc<p>def<br>ghi</p>',0,1,3,0)",
            "abcxdef<p>ghi</p>",
        ),
        ("prepare('abc<p>def<br>ghi</p>',0,1,2,1)", "abxef<p>ghi</p>"),
        (
            "prepare('<p>abc</p>def<br>ghi',0,1,3,0)",
            "<p>abcxdef</p>ghi",
        ),
        (
            "prepare('abc<ul><li>def</li><li>ghi</li></ul>jkl',0,1,3,0)",
            "abcxdef<ul><li>ghi</li></ul>jkl",
        ),
        (
            "prepare('abc<ul><li>def</li><li>ghi</li></ul>jkl',1,3,3,0)",
            "abc<ul><li>defxjkl</li></ul>",
        ),
    ] {
        vm.eval(setup).unwrap();
        vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
            .unwrap();
        assert_eq!(
            vm.eval("sel.isCollapsed && editor.innerHTML").unwrap(),
            format!("<div>{expected}</div>"),
            "{setup}"
        );
        vm.dispatch_key_event("keydown", "y", "KeyY", "y", 0, false, true)
            .unwrap();
        assert_eq!(
            vm.eval("editor.innerHTML").unwrap(),
            format!("<div>{}</div>", expected.replace('x', "xy")),
            "{setup}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn beforeinput_ranges_track_typing_across_paragraphs_and_tables() {
    let mut vm = new_parsed_test_vm(
        "https://typing-across-nodes.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        const selection = getSelection();
        const events = [];
        function prepare(html) {
          events.length = 0;
          editor.innerHTML = html;
          const nodes = editor.querySelectorAll("p, td");
          const start = nodes[0].firstChild;
          const end = nodes[nodes.length - 1].firstChild;
          selection.setBaseAndExtent(end, 1, start, 2);
          editor.onbeforeinput = e => {
            const [r] = e.getTargetRanges();
            events.push([e.type, e.inputType, e.data, r.startContainer === start,
                         r.startOffset, r.endContainer === end, r.endOffset].join("/"));
          };
          editor.oninput = e => {
            events.push([e.type, e.inputType, e.data, e.getTargetRanges().length].join("/"));
          };
        }
        "#,
    )
    .unwrap();
    let mut type_x = |setup: &str| {
        vm.eval(setup).unwrap();
        vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
            .unwrap();
        assert_eq!(
            vm.eval("events.join('|')").unwrap(),
            "beforeinput/insertText/x/true/2/true/1|input/insertText/x/0"
        );
        assert_eq!(
            vm.eval("selection.isCollapsed && selection.anchorNode === editor.querySelector('p, td').firstChild && selection.anchorOffset === 3").unwrap(),
            "true"
        );
        vm.eval("editor.innerHTML").unwrap()
    };
    assert_eq!(type_x("prepare('<p>abc</p><p>def</p>')"), "<p>abxef</p>");
    assert_eq!(
        type_x(
            "prepare('<table><tr><td>abc</td><td>def</td></tr></table><table><tr><td>ghi</td><td>jkl</td></tr></table>')"
        ),
        concat!(
            "<table><tbody><tr><td>abx</td><td></td></tr></tbody></table>",
            "<table><tbody><tr><td></td><td>kl</td></tr></tbody></table>"
        )
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_typing_replaces_plaintext_line_padding() {
    let mut vm = new_parsed_test_vm(
        "https://plaintext-typing.test/",
        "<!doctype html><div contenteditable='plaintext-only'></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        const selection = getSelection();
        const events = [];
        for (const kind of ["beforeinput", "input"]) {
          editor.addEventListener(kind, e => events.push([kind, e.inputType, e.data].join("/")));
        }
        function prepare(markup, style, node, from, to = from) {
          editor.style.whiteSpace = style;
          editor.innerHTML = markup;
          const point = node ? editor.querySelector(node).firstChild : editor;
          selection.setBaseAndExtent(point, from, point, to);
          events.length = 0;
        }
    "#,
    )
    .unwrap();
    for (setup, key, expected, offset) in [
        ("prepare('<br>', 'normal', null, 0)", "x", "x", 1),
        ("prepare('<br>', 'pre-wrap', null, 0)", " ", " ", 1),
        (
            "prepare('<b>\\n</b>', 'pre-line', 'b', 0)",
            "x",
            "<b>x</b>",
            1,
        ),
        (
            "prepare('<b>a\\n</b>', 'pre', 'b', 1)",
            "x",
            "<b>ax\n</b>",
            2,
        ),
        (
            "prepare('<b>a<br></b>', 'normal', 'b', 1)",
            "x",
            "<b>ax<br></b>",
            2,
        ),
        (
            "prepare('<b>AB</b>', 'normal', 'b', 1)",
            "  ",
            "<b>A&nbsp; B</b>",
            3,
        ),
        (
            "prepare('<b>AB</b>', 'pre-wrap', 'b', 1)",
            "  ",
            "<b>A  B</b>",
            3,
        ),
        (
            "prepare('<p style=\"white-space:normal\">AB</p>', 'pre', 'p', 1)",
            "  ",
            "<p style=\"white-space:normal\">A&nbsp; B</p>",
            3,
        ),
        (
            "prepare('<i>abc</i>', 'pre', 'i', 2, 1)",
            "x",
            "<i>axc</i>",
            2,
        ),
        (
            "prepare('<p>a</p><p><br></p>', 'pre', 'p', 1); editor.addEventListener('beforeinput', () => selection.collapse(editor.lastChild, 0), {once:true})",
            "x",
            "<p>a</p><p>x</p>",
            1,
        ),
    ] {
        vm.eval(setup).unwrap();
        let before = vm.eval("editor.innerHTML").unwrap();
        let code = if key == "x" { "KeyX" } else { "Space" };
        vm.dispatch_key_event("keydown", key, code, key, 0, false, true)
            .unwrap();
        assert_eq!(vm.eval("editor.innerHTML").unwrap(), expected, "{setup}");
        assert_eq!(
            vm.eval("events.join('|')").unwrap(),
            format!("beforeinput/insertText/{key}|input/insertText/{key}"),
            "{setup}"
        );
        assert_eq!(vm.eval("selection.isCollapsed && selection.anchorNode.nodeName + ':' + selection.anchorOffset").unwrap(),
            format!("#text:{offset}"), "{setup}");
        assert_eq!(
            vm.eval("document.execCommand('undo') && editor.innerHTML")
                .unwrap(),
            before,
            "{setup}"
        );
        assert_eq!(
            vm.eval("document.execCommand('redo') && editor.innerHTML")
                .unwrap(),
            expected,
            "{setup}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_typing_distinguishes_empty_lines_from_author_breaks() {
    let mut vm = new_parsed_test_vm(
        "https://typing-line-padding.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        const selection = getSelection();
        const events = [];
        for (const kind of ["beforeinput", "input"]) {
          editor.addEventListener(kind, e => events.push([kind, e.inputType, e.data].join("/")));
        }
        function prepare(html, text, from, to = from, mode = "normal") {
          editor.style.whiteSpace = mode;
          editor.innerHTML = html;
          const block = editor.firstChild;
          const node = text ? block.firstChild : block;
          selection.setBaseAndExtent(node, from, node, to);
          events.length = 0;
        }
        "#,
    )
    .unwrap();
    let mut type_key = |setup: &str, key: &str, caret: &str| {
        vm.eval(setup).unwrap();
        let code = if key == " " { "Space" } else { "KeyX" };
        vm.dispatch_key_event("keydown", key, code, key, 0, false, true)
            .unwrap();
        assert_eq!(
            vm.eval("events.join('|')").unwrap(),
            format!("beforeinput/insertText/{key}|input/insertText/{key}"),
            "{setup}"
        );
        assert_eq!(
            vm.eval("selection.isCollapsed && selection.anchorNode.nodeName + ':' + selection.anchorOffset")
                .unwrap(),
            caret,
            "{setup}"
        );
        vm.eval("editor.innerHTML").unwrap()
    };
    for (setup, expected, caret) in [
        ("prepare('<p><br></p>', false, 0)", "<p>x</p>", "#text:1"),
        (
            "prepare('<p>abc<br><br></p>', false, 2)",
            "<p>abc<br>x</p>",
            "#text:1",
        ),
        (
            "prepare('<p>abc<br></p>', true, 3)",
            "<p>abcx<br></p>",
            "#text:4",
        ),
        (
            "prepare('<p>abc<br></p>', true, 0, 3)",
            "<p>x<br></p>",
            "#text:1",
        ),
        (
            "prepare('<div><br><p>p</p></div>', false, 0)",
            "<div>x<p>p</p></div>",
            "#text:1",
        ),
        (
            "prepare('<p><br>next</p>', false, 0)",
            "<p>x<br>next</p>",
            "#text:1",
        ),
        (
            r"prepare('<p>abc\n\n</p>', true, 4, 4, 'pre-wrap')",
            "<p>abc\nx</p>",
            "#text:5",
        ),
        (
            r"prepare('<p>abc\n</p>', true, 3, 3, 'pre-wrap')",
            "<p>abcx\n</p>",
            "#text:4",
        ),
        (
            r"prepare('<p>abc\n\nnext</p>', true, 4, 4, 'pre-wrap')",
            "<p>abc\nx\nnext</p>",
            "#text:5",
        ),
        (
            r"prepare('<div>\n<p>p</p></div>', true, 0, 0, 'pre-wrap')",
            "<div>x<p>p</p></div>",
            "#text:1",
        ),
    ] {
        assert_eq!(type_key(setup, "x", caret), expected, "{setup}");
    }
    assert_eq!(
        type_key("prepare('<p>abc<br></p>', true, 3)", " ", "#text:4"),
        "<p>abc&nbsp;<br></p>"
    );
    assert_eq!(
        type_key(
            "prepare('<p>abc<br></p>', true, 3, 3, 'pre')",
            " ",
            "#text:4"
        ),
        "<p>abc <br></p>"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_caret_extends_and_reverses_ranges_from_the_anchor() {
    let mut vm = new_parsed_test_vm(
        "https://extend-selection.test/",
        "<!doctype html><div contenteditable>ab😀c</div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div"), sel = getSelection();
        host.focus();
        const text = host.firstChild;
        sel.collapse(text, 4);
        let starts = 0;
        text.addEventListener("selectstart", () => starts++);
        const report = () => [sel.anchorOffset, sel.focusOffset, sel.direction, sel.toString(), starts].join();
        "#,
    ).unwrap();
    for (key, expected) in [
        ("ArrowLeft", "4,2,backward,😀,1"),
        ("ArrowLeft", "4,1,backward,b😀,1"),
        ("ArrowRight", "4,2,backward,😀,1"),
        ("ArrowRight", "4,4,none,,1"),
        ("ArrowRight", "4,5,forward,c,2"),
        ("Home", "4,0,backward,ab😀,2"),
        ("End", "4,5,forward,c,2"),
    ] {
        vm.dispatch_key_event("keydown", key, key, "", 8, false, false)
            .unwrap();
        assert_eq!(vm.eval("report()").unwrap(), expected, "Shift+{key}");
    }

    vm.eval(r#"host.innerHTML = "<p>wor<i>l</i>d</p>"; sel.collapse(host.querySelector("i").firstChild, 0)"#).unwrap();
    for _ in 0..2 {
        vm.dispatch_key_event("keydown", "ArrowLeft", "ArrowLeft", "", 8, false, false)
            .unwrap();
    }
    assert_eq!(vm.eval("sel.toString()").unwrap(), "or");
    vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("host.innerHTML").unwrap(), "<p>w<i>l</i>d</p>");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_caret_rechecks_selection_after_selectstart() {
    let mut vm = new_parsed_test_vm(
        "https://extend-selection-listeners.test/",
        "<!doctype html><div contenteditable>abcd</div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div"), sel = getSelection(), text = host.firstChild;
        host.focus();
        sel.collapse(text, 0);
        const events = [];
        document.addEventListener("selectstart", event => {
          events.push(event.target === text && event.isTrusted && event.cancelable && !event.composed);
          if (events.length === 1) event.preventDefault();
          if (events.length === 2) sel.collapse(text, 2);
          if (events.length === 3) text.data = "z";
        });
        const report = () => [events.length, events.every(Boolean), sel.isCollapsed, sel.focusOffset].join();
        "#,
    ).unwrap();
    for (key, expected) in [
        ("ArrowLeft", "0,true,true,0"),
        ("ArrowRight", "1,true,true,0"),
        ("ArrowRight", "2,true,true,2"),
        ("ArrowRight", "3,true,true,0"),
    ] {
        vm.dispatch_key_event("keydown", key, key, "", 8, false, false)
            .unwrap();
        assert_eq!(vm.eval("report()").unwrap(), expected);
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_caret_collapses_the_live_selection_before_typing() {
    let mut vm = new_parsed_test_vm(
        "https://keyboard-selection-edge.test/",
        "<!doctype html><div contenteditable><p><a href=x>abc</a></p></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        host.focus();
        const sel = getSelection(), text = host.querySelector("a").firstChild;
        const changes = [];
        for (const type of ["beforeinput", "input"]) {
          host.addEventListener(type, event => changes.push(event.type));
        }
        const report = () => [sel.isCollapsed, sel.focusNode === text, sel.focusOffset, changes.length].join();
        "#,
    )
    .unwrap();
    let press = |vm: &mut StandaloneScriptVmHarness, key: &str| {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
    };
    for (key, offset) in [("ArrowLeft", 1), ("ArrowRight", 2), ("Home", 0), ("End", 3)] {
        for (anchor, focus) in [(1, 2), (2, 1)] {
            vm.eval(&format!(
                "sel.setBaseAndExtent(text, {anchor}, text, {focus})"
            ))
            .unwrap();
            press(&mut vm, key);
            assert_eq!(
                vm.eval("report()").unwrap(),
                format!("true,true,{offset},0"),
                "{key}"
            );
        }
    }
    vm.eval(
        r#"
        sel.setBaseAndExtent(text, 0, text, 3);
        host.addEventListener("keydown", e => e.preventDefault(), { once: true });
        "#,
    )
    .unwrap();
    press(&mut vm, "ArrowRight");
    assert_eq!(vm.eval("sel.toString()").unwrap(), "abc");
    vm.eval(
        r#"host.addEventListener("keydown", () => sel.setBaseAndExtent(text, 1, text, 2), { once: true });"#,
    )
    .unwrap();
    press(&mut vm, "ArrowRight");
    assert_eq!(vm.eval("report()").unwrap(), "true,true,2,0");
    vm.eval("sel.setBaseAndExtent(text, 0, text, text.length)")
        .unwrap();
    assert_eq!(vm.eval("sel.toString()").unwrap(), "abc");
    press(&mut vm, "ArrowRight");
    assert_eq!(vm.eval("report()").unwrap(), "true,true,3,0");
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("host.innerHTML + '|' + changes.join()").unwrap(),
        r#"<p><a href="x">abc</a>x</p>|beforeinput,input"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_caret_respects_graphemes_hard_breaks_and_editing_islands() {
    let mut vm = new_parsed_test_vm(
        "https://keyboard-editing-caret.test/",
        "<!doctype html><div contenteditable><p>A😀e\u{301}<b>xy</b><br>z</p><p><i contenteditable=false>skip</i>end</p><pre>one\ntwo</pre></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        host.focus();
        const sel = getSelection(), [p, q, pre] = host.children;
        sel.collapse(p.firstChild, 1);
        const here = () => [sel.focusNode.nodeName, sel.focusNode.textContent, sel.focusOffset].join("|");
        "#,
    )
    .unwrap();
    let check = |vm: &mut StandaloneScriptVmHarness, key: &str, expected: &str| {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("here()").unwrap(), expected, "{key}");
    };
    check(&mut vm, "ArrowRight", "#text|A😀e\u{301}|3");
    check(&mut vm, "ArrowRight", "#text|A😀e\u{301}|5");
    check(&mut vm, "ArrowLeft", "#text|A😀e\u{301}|3");
    check(&mut vm, "End", "#text|xy|2");
    check(&mut vm, "Home", "#text|A😀e\u{301}|0");
    check(&mut vm, "End", "#text|xy|2");
    check(&mut vm, "ArrowRight", "#text|z|0");
    check(&mut vm, "ArrowRight", "#text|z|1");
    check(&mut vm, "ArrowRight", "P|skipend|0");
    check(&mut vm, "ArrowRight", "#text|end|0");
    check(&mut vm, "ArrowLeft", "P|skipend|0");
    vm.eval("sel.collapse(pre.firstChild, 5)").unwrap();
    check(&mut vm, "Home", "#text|one\ntwo|4");
    check(&mut vm, "ArrowLeft", "#text|one\ntwo|3");
    check(&mut vm, "End", "#text|one\ntwo|3");
    vm.eval(
        r#"host.innerHTML = "<wbr><wbr><span contenteditable=false>island</span><wbr><wbr>";
           sel.collapse(host, 0);"#,
    )
    .unwrap();
    check(&mut vm, "End", "DIV|island|5");
    check(&mut vm, "Home", "DIV|island|0");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_typing_after_joining_at_a_link_keeps_only_the_text_formatting() {
    let mut vm = new_parsed_test_vm(
        "https://join-at-link.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(r#"
        const host = document.querySelector("div");
        const selection = getSelection();
        host.focus();
        const cases = [
          ['<p><a href="/">a</a></p>', '<p><a href="/">a</a>xy<i>b</i></p>'],
          ['<p><a href="/"><b>a</b><br></a></p>', '<p><a href="/"><b>a</b></a><b>xy</b><i>b</i></p>'],
          ['<p><b><a href="/">a<br></a></b></p>', '<p><b><a href="/">a</a>xy</b><i>b</i></p>'],
          ['<a href="/"><b>a</b></a><br>', '<a href="/"><b>a</b></a><b>xy</b><i>b</i>'],
          ['<a href="/">a<br></a>', '<a href="/">a</a>xy<i>b</i>'],
        ];
        let link, linked, text, tracked, initial;
        function prepare(i, backspace) {
          host.innerHTML = initial = cases[i][0] + "<p><i>b</i></p>";
          link = host.querySelector("a");
          linked = link.firstChild;
          text = linked.firstChild || linked;
          tracked = document.createRange();
          tracked.selectNodeContents(text);
          if (backspace) selection.collapse(host.querySelector("i").firstChild, 0);
          else selection.collapse(text, 1);
        }
        function check(i) {
          if (host.innerHTML !== cases[i][1]) return host.innerHTML;
          if (!selection.isCollapsed || selection.anchorOffset !== 2 ||
              link !== host.querySelector("a") || linked !== link.firstChild ||
              tracked.startContainer !== text || tracked.toString() !== "a") return "range";
          for (let n = 0; n < 3 && host.innerHTML !== initial; n++) {
            if (!document.execCommand("undo")) return "undo " + host.innerHTML;
          }
          if (host.innerHTML !== initial) return "undo " + host.innerHTML;
          return "ok";
        }
    "#).unwrap();
    let count: usize = vm.eval("cases.length").unwrap().parse().unwrap();
    for key in ["Backspace", "Delete"] {
        for index in 0..count {
            vm.eval(&format!("prepare({index}, {})", key == "Backspace"))
                .unwrap();
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            for (key, code) in [("x", "KeyX"), ("y", "KeyY")] {
                vm.dispatch_key_event("keydown", key, code, key, 0, false, true)
                    .unwrap();
            }
            assert_eq!(
                vm.eval(&format!("check({index})")).unwrap(),
                "ok",
                "{key} case {index}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_typing_at_link_edges_preserves_link_identity_and_continuations() {
    let mut vm = new_parsed_test_vm(
        "https://typing-at-link-edges.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div");
        const selection = getSelection();
        host.focus();
        let link, text, tracked;
        function prepare(markup, start, end = start) {
          host.innerHTML = "<p>" + markup + "</p>";
          link = host.querySelector("a");
          text = link;
          while (text.firstChild) text = text.firstChild;
          selection.setBaseAndExtent(text, start, text, end);
          tracked = new Range();
          tracked.selectNodeContents(text);
        }
        "#,
    )
    .unwrap();
    let type_keys = |vm: &mut StandaloneScriptVmHarness, keys: &str| {
        for key in keys.chars() {
            vm.dispatch_key_event(
                "keydown",
                &key.to_string(),
                &format!("Key{}", key.to_ascii_uppercase()),
                &key.to_string(),
                0,
                false,
                true,
            )
            .unwrap();
        }
    };
    for (markup, start, end, expected) in [
        ("<a href=x>abc</a>", 0, 0, r#"xy<a href="x">abc</a>"#),
        ("<a href=x>abc</a>z", 3, 3, r#"<a href="x">abc</a>xyz"#),
        ("<a href=x>abc</a>", 1, 1, r#"<a href="x">axybc</a>"#),
        ("<a href=x>abc</a>", 2, 3, r#"<a href="x">abxy</a>"#),
        ("<a name=x>abc</a>", 3, 3, r#"<a name="x">abcxy</a>"#),
        (
            r#"<a href=x style="display:block">abc</a>"#,
            3,
            3,
            r#"<a href="x" style="display:block">abcxy</a>"#,
        ),
        (
            "<a href=x><b>abc</b>def</a>",
            3,
            3,
            r#"<a href="x"><b>abcxy</b>def</a>"#,
        ),
    ] {
        vm.eval(&format!("prepare('{markup}', {start}, {end})"))
            .unwrap();
        type_keys(&mut vm, "xy");
        assert_eq!(vm.eval("host.firstChild.innerHTML").unwrap(), expected);
    }
    vm.eval(
        r#"prepare('<a href=x><b>abcd</b></a>def', 2);
            selection.extend(link.nextSibling, 2);"#,
    )
    .unwrap();
    type_keys(&mut vm, "xy");
    assert_eq!(
        vm.eval("host.firstChild.innerHTML").unwrap(),
        r#"<b><a href="x">ab</a>xy</b>f"#
    );
    vm.eval(
        r#"prepare('<a href=x class=link><b>abc</b></a>', 3);
               const bold = link.firstChild;
               const seen = [];
               host.onbeforeinput = e => {
                 const [r] = e.getTargetRanges();
                 seen.push(r.startContainer === text && r.startOffset === 3);
               };
               host.addEventListener("beforeinput", e => e.preventDefault(), { once:true });"#,
    )
    .unwrap();
    type_keys(&mut vm, "x");
    assert_eq!(
        vm.eval("link.firstChild === bold && selection.anchorNode === text")
            .unwrap(),
        "true"
    );
    type_keys(&mut vm, "x");
    assert_eq!(
        vm.eval(r#"host.onbeforeinput = null;
            [seen.join(), host.firstChild.innerHTML, link === bold.firstChild,
             link.firstChild === text, tracked.startContainer === text,
             tracked.toString(), selection.anchorNode === bold.lastChild, selection.anchorOffset].join("|")"#).unwrap(),
        r#"true,true|<b><a href="x" class="link">abc</a>x</b>|true|true|true|abc|true|1"#
    );
    assert_eq!(
        vm.eval(
            r#"document.execCommand("undo") && link.firstChild === bold && bold.firstChild === text
             && selection.anchorNode === text && selection.anchorOffset === 3"#
        )
        .unwrap(),
        "true"
    );
    vm.eval("prepare('<a href=x>abc</a>', 2, 3)").unwrap();
    type_keys(&mut vm, "xy");
    vm.eval("selection.collapse(text, 4)").unwrap();
    type_keys(&mut vm, "x");
    assert_eq!(
        vm.eval("host.firstChild.innerHTML").unwrap(),
        r#"<a href="x">abxy</a>x"#
    );
}

#[test]
fn exec_command_forward_delete_keeps_the_padding_break_at_a_cell_boundary() {
    let mut vm = new_parsed_test_vm(
        "https://forward-delete-cell-break.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("div"), selection = getSelection();
  const events = [];
  editor.oninput = event => events.push(event.inputType);
  for (const cell of ["<td>left<br></td>", "<th><b>left<br></b></th>"]) {
    for (const next of ["", "<td>right", "</tr><tr><td>right", "</tr></thead><tbody><tr><td>right"]) {
      editor.innerHTML = "<table><thead><tr>" + cell + next + "</table>after";
      const before = editor.innerHTML, br = editor.querySelector("br");
      const text = br.previousSibling;
      for (const [node, offset] of [[text, text.length], [br.parentNode, 1]]) {
        selection.collapse(node, offset);
        const range = selection.getRangeAt(0);
        if (!document.execCommand("forwardDelete") || editor.innerHTML !== before ||
            !br.isConnected || br.previousSibling !== text || selection.getRangeAt(0) !== range ||
            !selection.isCollapsed || selection.anchorNode !== node || selection.anchorOffset !== offset ||
            events.length || document.queryCommandEnabled("undo")) {
          return [before, editor.innerHTML, events, offset].join("|");
        }
      }
    }
  }
  // A break between runs in the same cell is still a deletion target.
  editor.innerHTML = "<table><tr><td>left<br>right</td><td>next</td></tr></table>";
  const cell = editor.querySelector("td"), before = editor.innerHTML;
  selection.collapse(cell.firstChild, 4);
  if (!document.execCommand("forwardDelete") || cell.innerHTML !== "leftright" ||
      events.join() !== "deleteContentForward" || !document.execCommand("undo") ||
      editor.innerHTML !== before) return "visible break";
  return "ok";
})()
"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_backspace_removes_an_extraneous_break_without_joining_cells() {
    let mut vm = new_parsed_test_vm(
        "https://delete-cell-break.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const editor = document.querySelector("div"), selection = getSelection();
  const failures = [];
  for (const separator of ["", "</tr>\n<tr>", "</tr></thead>\n<tbody><tr>"]) {
    const section = separator.includes("thead") ? "thead" : "tbody";
    editor.innerHTML = "<table><" + section + "><tr><th><b>left<br></b></th>" +
        separator + "<td>right</td></tr></table>";
    const grid = [...editor.querySelectorAll("table,thead,tbody,tr,th,td")];
    const left = editor.querySelector("b"), right = editor.querySelector("td");
    const text = right.firstChild;
    selection.collapse(text, 0);
    const before = editor.innerHTML;
    const events = [];
    editor.oninput = event => events.push(event.inputType);
    if (!document.execCommand("delete") || left.innerHTML !== "left" || right.innerHTML !== "right" ||
        !grid.every(node => node.isConnected) || !selection.isCollapsed ||
        selection.anchorNode !== text || selection.anchorOffset !== 0 ||
        events.join() !== "deleteContentBackward") {
      failures.push([separator, editor.innerHTML, events]);
    }
    const after = editor.innerHTML;
    if (!document.execCommand("undo") || editor.innerHTML !== before ||
        !document.execCommand("redo") || editor.innerHTML !== after) {
      failures.push([separator, "history"]);
    }
  }
  return JSON.stringify(failures);
})()
"#).unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_keeps_blank_lines_and_editing_boundaries_at_table_edges() {
    let mut vm = new_storage_html_test_vm("https://delete-table-break.test/");
    let result = vm.eval(r#"
(() => {
  const editor = document.createElement("div"), selection = getSelection();
  editor.contentEditable = "true";
  document.body.append(editor);
  const table = "<table><tr><td>right</td></tr></table>";
  for (const [prefix, expected] of [["left<br>", "left"], ["left<br><br>", "left<br><br>"],
                                    ["<p>left<br></p>", "<p>left<br></p>"]]) {
    editor.innerHTML = prefix + table;
    const text = editor.querySelector("td").firstChild;
    selection.collapse(text, 0);
    if (!document.execCommand("delete") || selection.anchorNode !== text ||
        editor.innerHTML !== expected + editor.querySelector("table").outerHTML) return editor.innerHTML;
  }
  for (const cell of ["<td><br>", "<td>left<br><br>", "<td contenteditable=false>left<br>",
                      "<td inert>left<br>"]) {
    editor.innerHTML = "<table><tr>" + cell + "<td>right</table>";
    const before = editor.innerHTML;
    selection.collapse(editor.querySelectorAll("td")[1].firstChild, 0);
    if (!document.execCommand("delete") || editor.innerHTML !== before) return editor.innerHTML;
  }
  editor.innerHTML = "<p>left<br></p>" + table;
  selection.collapse(editor.firstChild.firstChild, 4);
  if (!document.execCommand("forwardDelete") || editor.firstChild.innerHTML !== "left" ||
      selection.anchorNode !== editor || selection.anchorOffset !== 1 ||
      selection.focusNode !== editor || selection.focusOffset !== 2) return "table selection";
  return "ok";
})()
"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_deleting_table_contents_preserves_typing_lines_and_the_grid() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-table-delete.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm.eval(r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  const grid = () => [...box.querySelectorAll("table, tbody, tr, td, th")];
  const cells = () => [...box.querySelectorAll("td, th")];
  const contents = () => cells().map(cell => cell.innerHTML).join("|");
  for (const command of ["delete", "forwardDelete"]) {
    for (const backwards of [true, false]) {
      const select = (a, x, b, y) => backwards
        ? selection.setBaseAndExtent(b, y, a, x)
        : selection.setBaseAndExtent(a, x, b, y);
      box.innerHTML = "<table><tr><th>foo<th>bar<th>baz<tr><td>quz<td contenteditable=false>keep<td>qiz</table>";
      const before = box.innerHTML, nodes = grid(), first = cells()[0].firstChild, last = cells()[5].firstChild;
      select(first, 2, last, 1);
      const ok = document.execCommand(command);
      const after = box.innerHTML;
      if (!ok || contents() !== "fo|<br>|<br>|<br>|keep|iz" ||
          !nodes.every((node, i) => grid()[i] === node) ||
          selection.anchorNode !== first || selection.anchorOffset !== 2 || !selection.isCollapsed ||
          !document.execCommand("undo") || box.innerHTML !== before ||
          !document.execCommand("redo") || box.innerHTML !== after)
        failures.push([command, backwards, "across rows", contents()]);
      for (const tag of ["td", "th"]) {
        for (const mode of [true, false]) {
          document.execCommand("styleWithCSS", false, String(mode));
          box.innerHTML = "<table><tr>" + ["a", "<b>b</b>", "c", "<b>d</b>", "e"]
            .map(text => "<" + tag + ">" + text + "</" + tag + ">").join("") + "</tr></table>";
          const row = cells();
          select(row[1].firstChild.firstChild, 0, row[3].firstChild.firstChild, 1);
          if (!document.execCommand(command) || contents() !== "a|<br>|<br>|<br>|e" ||
              selection.anchorNode !== row[1] || selection.anchorOffset !== 0 || !selection.isCollapsed ||
              !document.queryCommandState("bold") || !document.execCommand("insertText", false, "B") ||
              contents() !== "a|<b>B</b>|<br>|<br>|e" ||
              !document.execCommand("insertText", false, "C") ||
              contents() !== "a|<b>BC</b>|<br>|<br>|e")
            failures.push([command, backwards, tag, mode, contents()]);
        }
      }
      box.innerHTML = "<table><tr><td>A<td>B<tr><td>C<td>D</table>";
      select(box, 0, box, 1);
      if (!document.execCommand(command) || box.innerHTML !== "<br>" ||
          selection.anchorNode !== box || selection.anchorOffset !== 0 || !selection.isCollapsed)
        failures.push([command, backwards, "whole table", box.innerHTML]);
    }
  }
  return JSON.stringify(failures);
})()
"#).expect("deleting ranges in tables");
    assert_eq!(result, "[]");
}

#[test]
fn exec_command_delete_across_tables_clears_cells_without_removing_the_grid() {
    let mut vm = new_storage_html_test_vm("https://edit-across-tables.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const host = document.createElement("div");
          host.contentEditable = "true";
          document.body.append(host);
          host.focus();
          const selection = getSelection();
          return ["delete", "forwardDelete", "insertText"].every(command => {
            host.innerHTML = "<table><tr><td>abc</td><td>def</td></tr>" +
              "<tr><td>row</td><td contenteditable=false>keep</td></tr></table>" +
              "<p>between</p><table><thead><tr><th>head</th></tr></thead>" +
              "<tbody><tr><td>ghi</td><td>jkl</td></tr></tbody></table>";
            const grid = () => [...host.querySelectorAll("table,thead,tbody,tr,th,td")];
            const before = grid();
            const cells = host.querySelectorAll("td, th");
            const start = cells[0].firstChild, end = cells[6].firstChild;
            selection.setBaseAndExtent(end, 1, start, 2);
            if (!document.execCommand(command, false, "X")) return false;
            const after = grid();
            const prefix = command === "insertText" ? "abX" : "ab";
            return before.length === after.length && after.every((node, i) => node === before[i]) &&
              !host.querySelector("p") && selection.isCollapsed && selection.anchorNode === start &&
              selection.anchorOffset === prefix.length &&
              [...cells].map(cell => cell.textContent).join("|") === prefix + "|||keep|||kl";
          });
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn exec_command_breaks_preserve_grids_when_replacing_a_table_edge_selection() {
    let mut vm = new_storage_html_test_vm("https://exec-command-break-table-edges.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.createElement('div');
  editor.contentEditable = 'true';
  document.body.append(editor);
  editor.focus();
  const selection = getSelection();
  const firstTable = text => `<table><tbody><tr><td>keep</td><td>${text}</td></tr><tr></tr></tbody></table>`;
  const nextTable = text => `<table><colgroup><col></colgroup><tbody><tr></tr></tbody><tbody><tr><td>${text}</td></tr></tbody></table>`;

  function insert(command, separator, edge) {
    document.execCommand('defaultParagraphSeparator', false, separator);
    const into = edge === 'into';
    const out = edge === 'out';
    editor.innerHTML = into ? `foo${nextTable('bar')}` :
      `${firstTable('foo')}${out ? 'bar' : `<p>remove</p>${nextTable('bar')}`}`;
    const cells = editor.querySelectorAll('td');
    const prefix = into ? editor : cells[1];
    const begin = prefix.firstChild;
    const end = out ? editor.lastChild : cells[cells.length - 1].firstChild;
    const grid = [...editor.querySelectorAll('table, colgroup, col, tbody, tr, td')];
    selection.setBaseAndExtent(end, 1, begin, 2);
    if (!document.execCommand(command) || !selection.isCollapsed) return false;

    const soft = command === 'insertLineBreak';
    const replacement = soft ? 'fo<br><br>' : `<${separator}>fo</${separator}><${separator}><br></${separator}>`;
    const expected = into ? `${replacement}${nextTable('ar')}` :
      `${firstTable(replacement)}${out ? 'ar' : nextTable('ar')}`;
    const caret = soft ? selection.anchorNode === prefix && selection.anchorOffset === 2 :
      selection.anchorNode === prefix.firstElementChild.nextElementSibling && selection.anchorOffset === 0;
    const after = [...editor.querySelectorAll('table, colgroup, col, tbody, tr, td')];
    return editor.innerHTML === expected && caret && after.length === grid.length &&
      after.every((node, i) => node === grid[i]);
  }

  const edges = ['into', 'out', 'across'];
  return edges.every(edge => insert('insertLineBreak', 'div', edge) &&
    ['div', 'p'].every(separator => insert('insertParagraph', separator, edge)));
})()
"#,
        )
        .expect("line and paragraph insertion should retain the partial tables and their cells");
    assert_eq!(result, "true");
}

#[test]
fn exec_command_breaks_keep_the_caret_at_selected_table_boundaries() {
    let mut vm = new_storage_html_test_vm("https://exec-command-table-breaks.test/");
    let result = vm.eval(r#"
(() => {
  const editor = document.createElement('div');
  editor.contentEditable = 'true';
  document.body.append(editor);
  editor.focus();
  const selection = getSelection();
  const results = [];
  for (const command of ['insertParagraph', 'insertLineBreak']) {
    const replace = (selector, start, end, expected) => {
      editor.innerHTML = '<table><tbody><tr><th>A</th><td>B</td></tr>' +
        '<tr><td>C</td><td contenteditable="false">keep</td></tr><tr><td>D</td></tr></tbody></table>';
      const node = editor.querySelector(selector);
      const grid = [...editor.querySelectorAll('table, tbody, tr, td, th')];
      const cells = [...editor.querySelectorAll('td, th')];
      selection.setBaseAndExtent(node, start, node, end);
      const changed = document.execCommand(command);
      const after = [...editor.querySelectorAll('table, tbody, tr, td, th')];
      return changed && grid.length === after.length && grid.every((part, i) => part === after[i])
        && cells.map(cell => cell.innerHTML).join('|') === expected
        && selection.isCollapsed && selection.anchorNode === node
        && selection.anchorOffset === Math.min(start, end);
    };
    results.push(replace('tbody', 0, 1, '<br>|<br>|C|keep|D'));
    results.push(replace('tbody', 3, 1, 'A|B|<br>|keep|<br>'));
    results.push(replace('tr', 1, 2, 'A|<br>|C|keep|D'));
    results.push(replace('table', 0, 1, '<br>|<br>|<br>|keep|<br>'));

    // The same content selected from inside the cells still takes a break.
    editor.innerHTML = '<table><tr><td>A</td><td>B</td></tr></table>';
    const [first, last] = editor.querySelectorAll('td');
    selection.setBaseAndExtent(first.firstChild, 0, last.firstChild, 1);
    const changed = document.execCommand(command);
    results.push(changed && first.contains(selection.anchorNode) && selection.isCollapsed
      && first.innerHTML === (command === 'insertParagraph'
        ? '<div><br></div><div><br></div>' : '<br><br>') && last.innerHTML === '<br>');
  }
  return JSON.stringify(results);
})()
"#).unwrap();
    assert_eq!(
        result,
        "[true,true,true,true,true,true,true,true,true,true]"
    );
}

#[test]
fn exec_command_insert_paragraph_keeps_text_only_elements_intact() {
    let mut vm = new_parsed_test_vm(
        "https://text-only-break.test/",
        "<!doctype html><html contenteditable><head style='display:block'></head><body></body></html>",
    );
    vm.eval(
        r#"
(() => {
  const selection = getSelection();
  for (const tag of ["title", "style", "script"]) {
    const element = document.createElement(tag);
    if (tag === "script") element.type = "text/plain";
    element.style.cssText = "display:block;white-space:pre-line";
    document.head.appendChild(element);
    const check = (command, value, offset) => {
      if (!document.execCommand(command) || document.head.lastChild !== element ||
          element.childElementCount || element.textContent !== value ||
          !selection.isCollapsed || selection.anchorNode !== element.firstChild ||
          selection.anchorOffset !== offset) {
        throw new Error(tag + ": " + document.head.innerHTML + " at " + selection.anchorOffset);
      }
    };
    selection.collapse(element, 0);
    check("insertParagraph", "\n\n", 1);
    check("insertParagraph", "\n\n\n", 2);
    element.textContent = "abXYcd";
    selection.setBaseAndExtent(element.firstChild, 2, element.firstChild, 4);
    check("insertParagraph", "ab\ncd", 3);
    element.style.whiteSpace = "normal";
    selection.collapse(element, 1);
    check("insertLineBreak", "ab\ncd\n", 6);
    element.style.display = "none";
    element.textContent = "foobar";
    selection.collapse(element.firstChild, 3);
    document.execCommand("insertLineBreak");
    if (element.textContent !== "foobar" || element.childElementCount) {
      throw new Error("insertLineBreak changed a hidden " + tag);
    }
    element.remove();
  }
})()
"#,
    )
    .expect("editing a text-only element should insert line feeds in its text");
}

#[test]
fn exec_command_insert_line_break_preserves_the_line_and_caret() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-line-break.test/",
        "<!doctype html><div contenteditable></div><textarea>ABC</textarea><input value='ABC'>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = document.getSelection();
  const events = [];
  for (const type of ["beforeinput", "textInput", "input"]) {
    host.addEventListener(type, event => events.push([type, event.inputType, event.data, event.isTrusted]));
  }
  host.focus();
  const cases = [];
  function insert(html, start, startOffset, end = start, endOffset = startOffset) {
    host.innerHTML = html;
    selection.setBaseAndExtent(start(host), startOffset, end(host), endOffset);
    const inserted = document.execCommand("insertLineBreak");
    cases.push([inserted, host.innerHTML, selection.anchorNode.nodeName, selection.anchorOffset]);
  }
  const text = host => host.firstChild;
  const firstBlockText = host => host.firstChild.firstChild;
  const lastBlockText = host => host.lastChild.firstChild;
  insert("A B", text, 1);
  insert("<b>AB</b>", firstBlockText, 2);
  insert("<p>AB<br></p>", text, 2);
  insert("<p>AB</p><p>CD</p>", firstBlockText, 2);
  insert("<b>AX</b><i>YB</i>", firstBlockText, 1, lastBlockText, 1);
  insert("<h1>AX</h1><p>YB</p>", firstBlockText, 1, lastBlockText, 1);
  insert(
    "<table><tbody><tr><td>AX</td><td>middle</td></tr><tr><td>another</td><td>YB</td></tr></tbody></table>",
    host => host.querySelector("td").firstChild, 1,
    host => host.querySelectorAll("td")[3].firstChild, 1,
  );
  const table = "<table><tbody><tr><td>AX</td><td>YB</td></tr><tr><td>M</td><td>N</td></tr></tbody></table>";
  const rowGroup = host => host.querySelector("tbody");
  const firstRow = host => host.querySelector("tr");
  insert(table, rowGroup, 0, rowGroup, 1);
  insert(table, firstRow, 1, firstRow, 2);
  insert(table + "<p>ZZ</p>", host => host.querySelector("td").firstChild, 1, lastBlockText, 1);
  insert(table, host => host, 0, host => host, 1);
  host.style.whiteSpace = "pre-line";
  insert("AXYB", text, 3, text, 1);
  insert("AB", text, 2);
  const inputEvents = events.every(event => JSON.stringify(event) === '["input","insertLineBreak",null,true]');
  const controls = Array.from(document.querySelectorAll("textarea, input")).map(control => {
    control.focus();
    control.setSelectionRange(1, 2);
    const enabled = document.queryCommandEnabled("insertLineBreak");
    const inserted = document.execCommand("insertLineBreak");
    return [enabled, inserted, control.value, control.selectionStart, control.selectionEnd];
  });
  return JSON.stringify([cases, events.length, inputEvents, controls]);
})()
"#,
        )
        .expect("line breaks should use the document selection and the insertion style");
    assert_eq!(
        result,
        concat!(
            r##"[[[true,"A<br>&nbsp;B","#text",0],[true,"<b>AB<br><br></b>","B",2],"##,
            r#"[true,"<p>AB<br><br></p>","P",2],[true,"<p>AB<br><br></p><p>CD</p>","P",2],"#,
            r##"[true,"<b>A<br></b><i>B</i>","#text",0],[true,"<h1>A<br>B</h1>","#text",0],"##,
            r#"[true,"<table><tbody><tr><td>A<br><br></td><td></td></tr><tr><td></td><td>B</td></tr></tbody></table>","TD",2],"#,
            r#"[true,"<table><tbody><tr><td><br></td><td><br></td></tr><tr><td>M</td><td>N</td></tr></tbody></table>","TBODY",0],"#,
            r#"[true,"<table><tbody><tr><td>AX</td><td><br></td></tr><tr><td>M</td><td>N</td></tr></tbody></table>","TR",1],"#,
            r##"[false,"<table><tbody><tr><td>AX</td><td>YB</td></tr><tr><td>M</td><td>N</td></tr></tbody></table><p>ZZ</p>","#text",1],"##,
            r##"[true,"<br><br>","DIV",1],[true,"A\nB","#text",0],[true,"AB\n<br>","DIV",2]],12,true,"##,
            r#"[[true,true,"A\nC",2,2],[true,true,"ABC",1,2]]]"#,
        )
    );
}

#[test]
fn exec_command_insert_paragraph_preserves_wrapping_after_a_collapsed_prefix() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-space-run.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(
        r#"
(() => {
  const editor = document.querySelector("div");
  const selection = getSelection();
  const nbsp = "\u00a0";
  const prefix = "a" + nbsp;
  editor.focus();
  for (const [mode, suffix, expected] of [
    ["normal", " " + nbsp + "b", nbsp + " b"],
    ["normal", "   " + nbsp.repeat(3) + "b", nbsp + " " + nbsp + " b"],
    ["normal", " " + nbsp, nbsp.repeat(2)],
    ["normal", nbsp.repeat(4) + "b", nbsp.repeat(4) + "b"],
    ["normal", " " + nbsp + "  b", nbsp.repeat(2) + "  b"],
    ["pre-line", "\t" + nbsp + "\nb", nbsp.repeat(2) + "\nb"],
    ["pre-wrap", " " + nbsp + "b", " " + nbsp + "b"],
  ]) {
    editor.style.whiteSpace = mode;
    editor.innerHTML = "<div><b></b></div>";
    const text = editor.firstChild.firstChild.appendChild(document.createTextNode(prefix + suffix));
    selection.collapse(text, prefix.length);
    const ok = document.execCommand("insertParagraph");
    const next = editor.lastChild.firstChild.firstChild;
    if (!ok || editor.childNodes.length !== 2 || editor.firstChild.textContent !== prefix ||
        next.data !== expected || !selection.isCollapsed || selection.focusNode !== next ||
        selection.focusOffset !== 0) {
      throw new Error(mode + " " + editor.innerHTML);
    }
  }
})()
"#,
    )
    .expect("a paragraph split should preserve visible spaces and the caret");
}

#[test]
fn exec_command_line_break_rebalances_only_the_new_lines_initial_spaces() {
    let mut vm = new_parsed_test_vm(
        "https://line-break-space-run.test/",
        "<!doctype html><div contenteditable></div>",
    );
    vm.eval(r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  const nbsp = "\u00a0";
  for (const [mode, suffix, expected] of [
    ["normal", nbsp.repeat(4) + "b", nbsp + " " + nbsp + " b"],
    ["normal", nbsp.repeat(4), nbsp + " " + nbsp.repeat(2)],
    ["pre-line", nbsp.repeat(2) + "\nb", nbsp.repeat(2) + "\nb"],
    ["pre-wrap", nbsp.repeat(4) + "b", nbsp.repeat(4) + "b"],
  ]) {
    host.style.whiteSpace = mode;
    const prefix = "a" + nbsp.repeat(3);
    host.textContent = prefix + suffix;
    selection.collapse(host.firstChild, prefix.length);
    if (!document.execCommand("insertLineBreak") ||
        host.firstChild.data !== prefix || host.lastChild.data !== expected ||
        !selection.isCollapsed || selection.focusNode !== host.lastChild || selection.focusOffset !== 0) {
      throw new Error(mode + " " + host.innerHTML);
    }
  }

  host.style.whiteSpace = "normal";
  host.innerHTML = "a<span>   &nbsp;b</span>";
  const text = host.lastChild.firstChild;
  const kept = document.createRange();
  kept.setStart(text, 4);
  kept.setEnd(text, 5);
  const observer = new MutationObserver(() => {});
  observer.observe(text, {characterData:true, characterDataOldValue:true});
  selection.collapse(host, 1);
  document.execCommand("insertLineBreak");
  const records = observer.takeRecords();
  observer.disconnect();
  if (host.innerHTML !== "a<br><span>&nbsp; b</span>" || kept.toString() !== "b" ||
      selection.focusNode !== text || selection.focusOffset !== 0 ||
      records.length !== 1 || records[0].oldValue !== "   " + nbsp + "b")
    throw new Error(host.innerHTML + " " + kept.toString() + " " + records.length);
})()
"#).expect("a break should preserve editable whitespace and live text offsets");
}

#[test]
fn exec_command_line_break_trims_only_collapsed_line_edges() {
    let mut vm = new_parsed_test_vm(
        "https://line-break-whitespace.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  for (const [content, offset, leading] of [
    ["  abc", 0, true], ["  abc", 1, true], ["  abc", 2, true],
    ["\t\nabc", 1, true], ["abc  ", 3, false], ["abc  ", 4, false], ["abc\t ", 4, false]
  ]) {
    host.textContent = content;
    const text = host.firstChild;
    const kept = document.createRange();
    kept.selectNodeContents(text);
    const observer = new MutationObserver(() => {});
    observer.observe(text, {characterData:true, characterDataOldValue:true});
    selection.collapse(text, offset);
    if (!document.execCommand("insertLineBreak") ||
        host.innerHTML !== (leading ? "<br>abc" : "abc<br><br>") ||
        kept.toString() !== "abc" || !selection.isCollapsed ||
        selection.anchorNode !== (leading ? text : host) ||
        selection.anchorOffset !== (leading ? 0 : 2))
      return JSON.stringify(["break", content, offset, host.innerHTML, kept.toString()]);
    const records = observer.takeRecords();
    observer.disconnect();
    if (records.length !== 1 || records[0].oldValue !== content)
      return JSON.stringify(["mutations", content, offset, records.length]);
    if (!document.execCommand("insertText", false, "Z") ||
        host.innerHTML !== (leading ? "<br>Zabc" : "abc<br>Z"))
      return JSON.stringify(["typing", content, offset, host.innerHTML]);
  }
  host.innerHTML = "<span> </span><b> ab</b>";
  selection.collapse(host.lastChild.firstChild, 1);
  if (!document.execCommand("insertLineBreak") || host.innerHTML !== "<span></span><b><br>ab</b>")
    return "inline: " + host.innerHTML;
  host.textContent = " x abc";
  selection.setBaseAndExtent(host.firstChild, 2, host.firstChild, 1);
  if (!document.execCommand("insertLineBreak") || host.innerHTML !== "<br>abc")
    return "replace: " + host.innerHTML;
  for (const [content, offset, mode, expected] of [
    ["a b", 1, "normal", "a<br>&nbsp;b"],
    ["\u00a0abc", 0, "normal", "<br>&nbsp;abc"],
    ["  abc", 1, "pre-wrap", " \n abc"],
    ["  abc", 0, "break-spaces", "\n  abc"],
    ["abc  \ndef", 4, "pre-line", "abc\n\ndef"],
  ]) {
    host.style.whiteSpace = mode;
    host.textContent = content;
    selection.collapse(host.firstChild, offset);
    if (!document.execCommand("insertLineBreak") || host.innerHTML !== expected)
      return JSON.stringify(["preserve", content, mode, host.innerHTML]);
  }
  return "ok";
})()
"#,
        )
        .expect("line breaks should preserve only visible whitespace");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_line_break_preserves_selected_inline_formatting() {
    let mut vm = new_parsed_test_vm(
        "https://line-break-formatting.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  document.execCommand("styleWithCSS", false, "true");
  for (const mode of ["element", "backward", "preceding", "contents", "text"]) {
    host.innerHTML = '<p>foo<span style="color:rgb(171, 205, 239)">bar</span>baz</p>';
    const p = host.firstChild;
    const run = p.querySelector("span");
    const suffix = p.lastChild;
    if (mode === "element") selection.setBaseAndExtent(p, 1, p, 2);
    if (mode === "backward") selection.setBaseAndExtent(p, 2, p, 1);
    if (mode === "preceding") selection.setBaseAndExtent(p.firstChild, 3, p, 2);
    if (mode === "contents") selection.selectAllChildren(run);
    if (mode === "text") selection.setBaseAndExtent(run.firstChild, 0, run.firstChild, 3);
    if (!document.execCommand("insertLineBreak") ||
        !selection.isCollapsed || p.textContent !== "foobaz" ||
        run.parentNode !== p || run.innerHTML !== "<br>" || p.lastChild !== suffix)
      return JSON.stringify([mode, "break", host.innerHTML]);
    const changed = host.innerHTML;
    if (!document.execCommand("insertText", false, "X") ||
        p.textContent !== "fooXbaz" || suffix.data !== "baz" ||
        getComputedStyle(selection.anchorNode.parentElement).color !== "rgb(171, 205, 239)")
      return JSON.stringify([mode, "typing", host.innerHTML]);
    if (!document.execCommand("undo") || host.innerHTML !== changed ||
        !document.execCommand("undo") || host.textContent !== "foobarbaz" ||
        !document.execCommand("redo") || host.innerHTML !== changed)
      return JSON.stringify([mode, "history", host.innerHTML]);
  }
  document.execCommand("styleWithCSS", false, "false");
  host.innerHTML = "<p>A<b><i>ab</i></b>z</p>";
  const p = host.firstChild;
  selection.setBaseAndExtent(p, 1, p, 2);
  if (!document.execCommand("insertLineBreak") || p.innerHTML !== "A<b><i><br></i></b>z" ||
      !document.queryCommandState("bold") || !document.queryCommandState("italic") ||
      !document.execCommand("insertText", false, "Y") || p.textContent !== "AYz" ||
      !selection.anchorNode.parentElement.closest("b") ||
      !selection.anchorNode.parentElement.closest("i"))
    return "nested: " + host.innerHTML;
  for (const html of ["<span>ab</span>", '<span class="plain">ab</span>', "<img><b>ab</b>"]) {
    p.innerHTML = "A" + html + "z";
    selection.setBaseAndExtent(p, 1, p, p.childNodes.length - 1);
    if (!document.execCommand("insertLineBreak") || p.innerHTML !== "A<br>z" ||
        document.queryCommandState("bold") || document.queryCommandState("italic"))
      return JSON.stringify(["plain", html, p.innerHTML]);
  }
  return "ok";
})()
"#,
        )
        .expect("a line break should retain the selected formatting for typing");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_reuses_preformatted_newlines_at_the_end_of_a_line() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-terminal-newline.test/",
        "<!doctype html><div id='editor' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const editor = document.querySelector("#editor");
  const selection = getSelection();
  const cases = [];
  for (const command of ["insertParagraph", "insertLineBreak"]) {
    editor.innerHTML = "<pre><em>first\n</em></pre>";
    const line = editor.querySelector("em");
    const text = line.firstChild;
    const retained = document.createRange();
    retained.setStart(text, 1);
    retained.setEnd(text, 4);
    selection.collapse(text, text.length);
    const breakInserted = document.execCommand(command)
      && line.innerHTML === "first\n<br>" && line.firstChild === text
      && selection.anchorNode === line && selection.anchorOffset === 1
      && retained.startContainer === text && retained.toString() === "irs";
    const typed = document.execCommand("insertText", false, "next")
      && line.innerHTML === "first\nnext" && line.firstChild === text
      && selection.anchorNode === text && selection.anchorOffset === 10;
    cases.push([breakInserted, typed]);
  }
  editor.innerHTML = "<pre><em>first\n</em>second</pre>";
  let pre = editor.firstChild;
  selection.collapse(pre.firstChild.firstChild, 6);
  const preservesInternalBreak = document.execCommand("insertParagraph")
    && pre.innerHTML === "<em>first\n<br></em>second"
    && selection.anchorNode === pre.lastChild && selection.anchorOffset === 0;
  editor.innerHTML = '<pre style="white-space: normal">first\n</pre>';
  pre = editor.firstChild;
  selection.collapse(pre.firstChild, 6);
  const collapsed = document.execCommand("insertParagraph")
    && pre.innerHTML === "first\n<br><br>";
  return JSON.stringify({ cases, preservesInternalBreak, collapsed });
})()
"##,
        )
        .expect("line insertion should reuse a terminal preserved newline");
    assert_eq!(
        result,
        r#"{"cases":[[true,true],[true,true]],"preservesInternalBreak":true,"collapsed":true}"#,
    );
}

#[test]
fn exec_command_insert_paragraph_preserves_formatting_and_document_separator() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-paragraph.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const command = "defaultParagraphSeparator";
  const initial = document.queryCommandValue(command);
  const changed = document.execCommand(command, false, "P");
  const invalid = document.execCommand(command, false, "unsupported");
  const child = document.body.appendChild(document.createElement("iframe")).contentDocument;
  const state = [initial, changed, invalid, document.queryCommandValue(command), child.queryCommandValue(command)];
  const host = document.querySelector("[contenteditable]");
  host.focus();
  const selection = getSelection();
  const events = [];
  host.onbeforeinput = event => events.push(event.type);
  host.oninput = event => events.push([event.type, event.inputType, event.data]);

  host.innerHTML = '<p id="original"><b>text</b></p>';
  selection.collapse(host.querySelector("b").firstChild, 4);
  const split = document.execCommand("insertParagraph");
  const formatted = [host.innerHTML, selection.anchorNode.nodeName, selection.anchorOffset];

  host.innerHTML = '<ul><li>A<ul><li>X</li><li><br></li><li>Y</li></ul></li><li>B</li></ul>';
  selection.collapse(host.querySelector("ul ul li:nth-child(2)"), 0);
  const outdented = document.execCommand("insertParagraph");
  const list = host.innerHTML;
  host.innerHTML = '<div>A<div contenteditable="false">protected</div></div>';
  const island = host.querySelector('[contenteditable="false"]');
  selection.collapse(host.firstChild.firstChild, 1);
  const splitAtIsland = document.execCommand("insertParagraph");
  const islandMovedIntact = host.lastChild.firstChild === island && island.textContent === "protected";
  host.innerHTML = '<ul contenteditable><li><br></li></ul>';
  const editableList = host.firstChild;
  selection.collapse(editableList.firstChild, 0);
  const atListBoundary = document.execCommand("insertParagraph");
  const listPreserved = host.firstChild === editableList && editableList.innerHTML === "<li><br></li>";
  return JSON.stringify([
    state, split, formatted, outdented, list, splitAtIsland, islandMovedIntact,
    atListBoundary, listPreserved, events,
  ]);
})()
"#,
        )
        .expect("paragraph insertion should operate on the retained editing selection");
    assert_eq!(
        result,
        concat!(
            r#"[["div",true,false,"p","div"],true,["<p id=\"original\"><b>text</b></p><p><b><br></b></p>","B",0],true,"#,
            r#""<ul><li>A<ul><li>X</li></ul></li><li><br><ul><li>Y</li></ul></li><li>B</li></ul>","#,
            r#"true,true,true,true,[["input","insertParagraph",null],["input","insertParagraph",null],"#,
            r#"["input","insertParagraph",null]]]"#,
        ),
    );
}

#[test]
fn exec_command_insert_paragraph_copies_formatting_to_an_empty_first_paragraph() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-start.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  function split(html, selector) {
    host.innerHTML = html;
    const original = host.querySelector(selector);
    const text = original.firstChild;
    selection.collapse(text, 0);
    if (!document.execCommand("insertParagraph") || !selection.isCollapsed ||
        selection.focusNode !== text || selection.focusOffset !== 0 ||
        !host.lastChild.contains(original)) {
      throw new Error("The caret and original formatting must stay with the text");
    }
    return host.firstChild.outerHTML;
  }
  return [
    split('<p><b id="outer" class="bold"><i id="inner">foo</i></b></p>', "i"),
    split('<p><a href="x"><b>foo</b></a></p>', "b"),
    split('<p><b><a href="x">foo</a></b></p>', "a"),
    split("<p>before<b>foo</b></p>", "b"),
  ].join("|");
})()
"#,
        )
        .expect("a leading split should preserve formatting without duplicating IDs or links");
    assert_eq!(
        result,
        r#"<p><b class="bold"><i><br></i></b></p>|<p><br></p>|<p><b><br></b></p>|<p>before</p>"#,
    );
}

#[test]
fn exec_command_insert_paragraph_exits_a_terminal_link_and_keeps_outer_typing_styles() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-end-link.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  document.execCommand("styleWithCSS", false, "false");
  for (const [html, bold] of [
    ['<p><a href="x">foo<br></a></p>', false],
    ['<p><a href="x"><b>foo<br></b></a></p>', false],
    ['<div><b><a href="x">foo&nbsp;</a></b></div>', true],
    ['<p><b><a href="x">foo<br></a></b></p>', true],
  ]) {
    host.innerHTML = html;
    const link = host.querySelector("a");
    const text = (link.querySelector("b") || link).firstChild;
    selection.collapse(text, text.length);
    if (!document.execCommand("insertParagraph")) return "split failed";
    const next = host.lastChild;
    if (host.firstChild.outerHTML !== html || host.querySelector("a") !== link ||
        next.innerHTML !== "<br>" || !selection.isCollapsed ||
        selection.anchorNode !== next || selection.anchorOffset !== 0 ||
        document.queryCommandState("underline") || document.queryCommandState("bold") !== bold ||
        !document.execCommand("insertText", false, "x") ||
        next.innerHTML !== (bold ? "<b>x</b>" : "x")) {
      return host.innerHTML;
    }
  }

  host.innerHTML = '<p><b><a href="x">foo</a></b></p>';
  selection.collapse(host.querySelector("a").firstChild, 3);
  if (!document.execCommand("insertParagraph") || host.lastChild.innerHTML !== "<b><br></b>") {
    return host.innerHTML;
  }

  for (const suffix of ["bar", "<br><br>", '<br contenteditable="false">']) {
    host.innerHTML = '<p><a href="x">foo' + suffix + '</a></p>';
    selection.collapse(host.querySelector("a").firstChild, 3);
    if (!document.execCommand("insertParagraph") ||
        host.innerHTML !== '<p><a href="x">foo</a></p><p><a href="x">' + suffix + '</a></p>') {
      return host.innerHTML;
    }
  }
  return "ok";
})()
"#,
        )
        .expect("links should continue only when they have content after the split");
    assert_eq!(result, "ok");
}

#[test]
fn exec_command_insert_paragraph_keeps_a_trailing_break_inside_the_typing_style() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-end.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  function split(html) {
    host.innerHTML = html;
    const br = host.querySelector("br");
    selection.collapse(host.querySelector("b").firstChild, 3);
    if (!document.execCommand("insertParagraph") || !selection.isCollapsed ||
        selection.focusNode !== br.parentNode || selection.focusOffset !== 0 ||
        host.querySelector("br") !== br) {
      throw new Error("The caret must precede the existing break");
    }
    return host.innerHTML;
  }
  const list = split('<ul><li><span style="color: red;"><b id="b">foo</b><br></span></li></ul>');
  document.execCommand("insertText", false, "x");
  return [
    list, host.querySelector("li:last-child").innerHTML,
    split("<p><b>foo</b><br></p>"),
    split("<p><b>foo</b><br><br></p>"),
    split('<p><b>foo</b><br contenteditable="false"></p>'),
  ].join("|");
})()
"#,
        )
        .expect("only a single editable trailing break should inherit the typing style");
    assert_eq!(
        result,
        concat!(
            r#"<ul><li><span style="color: red;"><b id="b">foo</b></span></li>"#,
            r#"<li><span style="color: red;"><b><br></b></span></li></ul>|"#,
            r#"<span style="color: red;"><b>x</b></span>|"#,
            "<p><b>foo</b></p><p><b><br></b></p>|",
            "<p><b>foo</b></p><p><br><br></p>|",
            r#"<p><b>foo</b></p><p><br contenteditable="false"></p>"#,
        ),
    );
}

#[test]
fn insert_paragraph_discards_only_fully_selected_inline_formatting() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-selection.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  host.focus();
  const replace = (html, select, command = "insertParagraph") => {
    host.innerHTML = html;
    const span = host.querySelector("span");
    select(span, span.firstChild);
    if (!document.execCommand(command) || !selection.isCollapsed)
      throw new Error(command + " failed to collapse the selection");
    return [host.innerHTML, span.isConnected, selection.anchorNode.nodeName, selection.anchorOffset];
  };
  const styled = '<p>foo<b><span class="red">bar</span></b>baz</p>';
  return JSON.stringify([
    replace(styled, (_, text) => selection.setBaseAndExtent(text, 3, text, 0)),
    replace('<p>foo<a href="x"><span>bar</span></a>baz</p>',
            span => selection.setBaseAndExtent(span, 0, span, 1)),
    replace(styled, (_, text) => selection.setBaseAndExtent(text, 0, text, 2)),
    replace('<p>foo<span>bar</span>baz</p>',
            (_, text) => selection.setBaseAndExtent(text, 0, host.firstChild.lastChild, 3)),
    replace('<p>foo<span>bar</span>baz</p>',
            (_, text) => selection.setBaseAndExtent(text, 0, text, 3), "insertLineBreak"),
  ]);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::json!([
            ["<p>foo</p><p>baz</p>", false, "#text", 0],
            ["<p>foo</p><p>baz</p>", false, "#text", 0],
            [
                r#"<p>foo</p><p><b><span class="red">r</span></b>baz</p>"#,
                true,
                "#text",
                0
            ],
            ["<p>foo</p><p><br></p>", false, "P", 0],
            ["<p>foo<span><br></span>baz</p>", true, "#text", 0],
        ])
    );
}

#[test]
fn insert_paragraph_keeps_typing_style_after_removing_the_selected_wrapper() {
    let mut vm = new_parsed_test_vm(
        "https://paragraph-typing.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const selection = getSelection();
  const split = (markup, selector) => {
    host.innerHTML = "<div>foo" + markup + "baz</div>";
    host.focus();
    const text = host.querySelector(selector).firstChild;
    selection.setBaseAndExtent(text, 0, text, text.length);
    return document.execCommand("insertParagraph")
        && host.innerHTML === "<div>foo</div><div>baz</div>";
  };
  const type = value => document.execCommand("insertText", false, value);
  document.execCommand("styleWithCSS", false, "false");
  if (!split("<b><i>abc</i></b>", "i")
      || !document.queryCommandState("bold") || !document.queryCommandState("italic")
      || !type("d") || !type("e")
      || host.innerHTML !== "<div>foo</div><div><b><i>de</i></b>baz</div>")
    return "nested formatting: " + host.innerHTML;

  if (!split('<a href="x"><strong>abc</strong></a>', "strong")
      || document.queryCommandState("underline") || !type("x")
      || host.innerHTML !== "<div>foo</div><div><b>x</b>baz</div>")
    return "anchor: " + host.innerHTML;

  host.innerHTML = "<div>foo<b>pre<i>abc</i></b>baz</div>";
  const inner = host.querySelector("i").firstChild;
  selection.setBaseAndExtent(inner, 3, inner, 0);
  if (!document.execCommand("insertParagraph") || !type("x")
      || host.innerHTML !== "<div>foo<b>pre</b></div><div><b><i>x</i></b>baz</div>")
    return "outer style: " + host.innerHTML;

  document.execCommand("styleWithCSS", false, "true");
  if (!split('<span style="font-size:15px;color:red">abc</span>', "span")
      || document.queryCommandValue("foreColor") !== "rgb(255, 0, 0)" || !type("x"))
    return "color: " + host.innerHTML;
  const style = getComputedStyle(selection.anchorNode.parentElement);
  if (style.fontSize !== "15px" || style.color !== "rgb(255, 0, 0)") return host.innerHTML;
  selection.collapse(host.firstChild.firstChild, 0);
  return document.queryCommandValue("foreColor");
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "rgb(0, 0, 0)");
}

#[test]
fn exec_command_insert_paragraph_uses_document_separator_at_heading_end() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-heading-split.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const editor = document.querySelector("[contenteditable]");
  editor.focus();
  document.execCommand("defaultParagraphSeparator", false, "p");
  const selection = getSelection();
  function split(html, selector, start, end = start) {
    editor.innerHTML = html;
    const container = editor.querySelector(selector);
    const node = container.firstChild || container;
    selection.setBaseAndExtent(node, start, node, end);
    const applied = document.execCommand("insertParagraph");
    return [applied, editor.innerHTML, selection.focusNode.nodeName, selection.focusOffset];
  }
  return JSON.stringify([
    split('<h3 id="original" class="title">abc</h3>', "h3", 0, 3),
    split("<h3></h3>", "h3", 0),
    split("<h3><em>abc<br></em></h3>", "em", 3),
    split("<h3><em>abc<br><br></em></h3>", "em", 3),
    split("<h3>abc</h3>", "h3", 1),
  ]);
})()
"#,
        )
        .expect("paragraph insertion should continue headings at the correct boundary");
    assert_eq!(
        result,
        concat!(
            r#"[[true,"<h3 id=\"original\" class=\"title\"><br></h3><p class=\"title\"><br></p>","P",0],"#,
            r#"[true,"<h3><br></h3><p><br></p>","P",0],"#,
            r#"[true,"<h3><em>abc</em></h3><p><em><br></em></p>","EM",0],"#,
            r#"[true,"<h3><em>abc</em></h3><h3><em><br><br></em></h3>","EM",0],"#,
            r##"[true,"<h3>a</h3><h3>bc</h3>","#text",0]]"##,
        ),
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_enter_inserts_a_paragraph_in_the_live_editing_host() {
    let mut vm = new_parsed_test_vm(
        "https://keyboard-insert-paragraph.test/",
        "<!doctype html><div contenteditable><p>AB</p></div>",
    );
    vm.eval(
        r#"
const host = document.querySelector("[contenteditable]");
host.focus();
getSelection().collapse(host.querySelector("p").firstChild, 1);
const events = [];
for (const type of ["beforeinput", "input"]) {
  host.addEventListener(type, event => events.push(event.inputType));
}
"#,
    )
    .expect("editable selection and input listeners");
    vm.dispatch_key_event("keypress", "Enter", "Enter", "\r", 0, false, true)
        .expect("keyboard input");
    assert_eq!(
        vm.eval("host.innerHTML + '|' + events.join(',')").unwrap(),
        "<p>A</p><p>B</p>|insertParagraph,insertParagraph"
    );
}

#[test]
fn exec_command_css_styling_is_document_local() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-css-styling.test/",
        "<!doctype html><body>plain",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const state = (doc = document) => doc.queryCommandState("styleWithCSS");
  const before = state();
  let inputEvents = 0;
  document.addEventListener("beforeinput", () => ++inputEvents);
  document.addEventListener("input", () => ++inputEvents);
  const toggles = [];
  for (const [command, value] of [
    ["StYlEwItHcSs", true], ["styleWithCSS", "FALSE"], ["styleWithCSS", "false "],
    ["UseCSS", true], ["useCSS", false],
  ]) {
    toggles.push([document.execCommand(command, false, value), state()]);
  }
  const queries = [document.queryCommandSupported("useCSS"),
    document.queryCommandEnabled("styleWithCSS"), document.queryCommandIndeterm("styleWithCSS"),
    document.queryCommandState("useCSS"), document.queryCommandValue("styleWithCSS")];
  const frame = document.body.appendChild(document.createElement("iframe"));
  const child = frame.contentDocument;
  const newDocument = state(child);
  child.execCommand("styleWithCSS", false, true);
  document.execCommand("styleWithCSS", false, false);
  child.open();
  child.write("<!doctype html><body>reopened");
  child.close();
  const reopened = [state(child), state(), child.body.textContent];
  const appliedAfterRemoval = child.execCommand("styleWithCSS", false, {
    toString() {
      frame.remove();
      return "true";
    },
  });
  const detached = [child.queryCommandSupported("styleWithCSS"), state(child),
    child.queryCommandEnabled("useCSS"), appliedAfterRemoval];
  const windowless = document.implementation.createHTMLDocument("");
  const appliedWithoutWindow = windowless.execCommand("useCSS", false, false);
  return JSON.stringify([
    before, toggles, queries, newDocument, reopened, detached, appliedWithoutWindow, inputEvents,
  ]);
})()
"#,
        )
        .expect("CSS styling mode should persist for the same active Document");
    assert_eq!(
        result,
        r#"[false,[[true,true],[true,false],[true,true],[true,false],[true,true]],[true,true,false,false,""],false,[true,false,"reopened"],[false,false,false,false],false,0]"#
    );
}

#[test]
fn exec_command_insert_html_keeps_the_tail_when_a_callback_moves_the_paragraph() {
    let mut vm = new_parsed_test_vm(
        "https://exec-command-insert-html.test/",
        "<!doctype html><div id='source' contenteditable><p>ABC<move-on-detach>marker</move-on-detach>DEF</p></div><div id='destination' contenteditable></div>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const source = document.querySelector("#source");
  const destination = document.querySelector("#destination");
  const paragraph = source.firstChild;
  let disconnects = 0;
  customElements.define("move-on-detach", class extends HTMLElement {
    disconnectedCallback() {
      if (++disconnects === 1) destination.append(paragraph);
    }
  });
  source.focus();
  document.getSelection().collapse(paragraph.firstChild, 1);
  const inserted = document.execCommand("insertHTML", false, "<p>one</p>");
  return [inserted, disconnects, source.innerHTML, destination.innerHTML].join("|");
})()
"##,
        )
        .expect("a reparenting callback should preserve the original paragraph contents");
    assert_eq!(
        result,
        "false|1||<p>ABC<move-on-detach>marker</move-on-detach>DEF</p>"
    );
}

#[test]
fn selection_to_string_includes_only_breaks_inside_the_range() {
    let mut vm = new_parsed_test_vm(
        "https://selection-breaks.test/",
        "<!doctype html><div>A<br>B</div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const [a, br, b] = host.childNodes;
  const selection = getSelection();
  for (const [start, end, expected] of [
    [[host, 0], [br, 0], "A"],
    [[br, 0], [host, 3], "\nB"],
    [[br, 0], [br, 0], ""],
    [[host, 1], [host, 2], "\n"],
    [[a, 1], [b, 0], "\n"],
    [[b, 1], [a, 0], "A\nB"],
  ]) {
    selection.setBaseAndExtent(...start, ...end);
    if (String(selection) !== expected || String(selection.getRangeAt(0)) !== expected.replaceAll("\n", ""))
      return JSON.stringify([expected, String(selection), String(selection.getRangeAt(0))]);
  }
  for (const [html, expected] of [
    ["<br>one<br><br>two<br>", "\none\n\ntwo\n"],
    ["one  <br>  two", "one\ntwo"],
    ["<pre>one  <br>  two</pre>", "one  \n  two"],
    ["<div>one</div><br>two", "one\n\ntwo"],
    ["one<br><div>two</div>", "one\ntwo"],
  ]) {
    host.innerHTML = html;
    selection.selectAllChildren(host);
    if (String(selection) !== expected) return JSON.stringify([html, String(selection)]);
  }
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_to_string_tracks_rendered_breaks_in_a_live_range() {
    let mut vm = new_parsed_test_vm(
        "https://selection-breaks.test/",
        "<!doctype html><div>A<span><br></span>B</div>",
    );
    vm.publish_layout_for_test().unwrap();
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector("div");
  const span = host.querySelector("span");
  const br = span.firstChild;
  const selection = getSelection();
  selection.selectAllChildren(host);
  const range = selection.getRangeAt(0);
  const check = expected => selection.toString() === expected &&
    selection.getRangeAt(0) === range && range.toString() === "AB";
  if (!check("A\nB")) return "initial";
  for (const node of [br, span]) {
    for (const css of ["display:none", "user-select:none", "visibility:hidden"]) {
      node.style.cssText = css;
      if (!check("AB")) return node.nodeName + " " + css;
      node.style.cssText = "";
      if (!check("A\nB")) return "restoring " + css;
    }
  }
  span.inert = true;
  if (!check("AB")) return "inert";
  span.inert = false;
  span.style.display = "contents";
  if (!check("A\nB")) return "contents ancestor";
  br.style.display = "contents";
  if (!check("AB")) return "contents break";
  br.style.display = "";
  br.replaceWith(document.createElementNS("http://www.w3.org/2000/svg", "br"));
  if (!check("AB")) return "non-HTML";
  span.replaceChildren(br);
  const shadow = span.attachShadow({mode:"open"});
  if (!check("AB")) return "unslotted";
  shadow.innerHTML = "<slot></slot>";
  if (!check("A\nB")) return "slotted";
  shadow.firstChild.style.display = "none";
  if (!check("AB")) return "hidden slot";
  shadow.firstChild.style.cssText = "user-select:none";
  if (!check("AB")) return "unselectable slot";
  br.style.userSelect = "text";
  if (!check("A\nB")) return "selectable break";
  br.style.userSelect = "";
  shadow.firstChild.style.cssText = "";
  host.style.userSelect = "none";
  selection.selectAllChildren(span);
  if (String(selection) !== "") return "unselectable ancestor";
  span.style.userSelect = "all";
  if (String(selection) !== "\n") return "selectable descendant";
  return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_to_string_uses_rendered_native_range_projection() {
    let mut vm = new_storage_test_vm("https://selection-rendered-string.test/");

    vm
        .eval(
            r##"
(() => {
  const root = document.createElement("div");
  (document.body || document.documentElement || document).appendChild(root);
  const selection = getSelection();

  function selectedStringFor(range) {
    selection.removeAllRanges();
    selection.addRange(range);
    return selection.toString();
  }

  const p = document.createElement("div");
  p.append("\n");
  const hiddenStyle = document.createElement("style");
  hiddenStyle.style.display = "none";
  hiddenStyle.textContent = "hidden";
  const visibleStyle = document.createElement("style");
  visibleStyle.style.display = "block";
  visibleStyle.textContent = "style   text\nline";
  const hiddenScript = document.createElement("script");
  hiddenScript.textContent = "hiddenScript()";
  const visibleScript = document.createElement("script");
  visibleScript.style.display = "block";
  visibleScript.textContent = "function x() {\n  return 1;\n}";
  const pre = document.createElement("pre");
  pre.textContent = "PASS";
  p.append(hiddenStyle, visibleStyle, "\n", hiddenScript, "\n", visibleScript, "\n", pre);
  root.appendChild(p);

  const table = document.createElement("table");
  table.innerHTML = "<tr><td id=left>Foo</td><td id=right>Hello</td></tr>";
  root.appendChild(table);
  const rangeFromElementEnd = document.createRange();
  rangeFromElementEnd.setStart(table.querySelector("#left"), 1);
  rangeFromElementEnd.setEnd(table.querySelector("#right").firstChild, 4);

  const basic = document.createElement("div");
  basic.innerHTML = "\n  a<span style='user-select: none;'>b</span>c\n";
  const nested = document.createElement("div");
  nested.innerHTML = "\n  start <span style='user-select: none;'>unselectable <strong>nested</strong> text</span> end\n";
  const container = document.createElement("div");
  container.style.userSelect = "none";
  container.innerHTML = "<span style='user-select: text;'>selectable</span> unselectable <span style='user-select: text;'>text</span>";
  const contentHidden = document.createElement("div");
  contentHidden.setAttribute("style", "content-visibility: hidden");
  contentHidden.textContent = "hidden content";
  const inlineWhitespace = document.createElement("div");
  inlineWhitespace.append("alpha\n  ", Object.assign(document.createElement("span"), {
    textContent: "\n beta\n"
  }), "\n gamma");
  root.append(basic, nested, container, contentHidden, inlineWhitespace);
globalThis.__readFixture = () => {
  const scriptStyleRange = document.createRange();
  scriptStyleRange.selectNode(p);
  const scriptStyle = selectedStringFor(scriptStyleRange).replace(/\r\n/g, "\n");
  const fromElementEnd = selectedStringFor(rangeFromElementEnd).trim();
  function selectContents(node) {
    const range = document.createRange();
    range.selectNodeContents(node);
    return selectedStringFor(range);
  }

  return [
    scriptStyle,
    fromElementEnd,
    selectContents(basic),
    selectContents(nested),
    selectContents(container),
    selectContents(contentHidden),
    selectContents(inlineWhitespace)
  ].join("|");
};
})()
"##,
        )
        .expect("selection rendered string probe should evaluate");
    vm.publish_layout_for_test()
        .expect("publish prepared fixture");
    let result = vm
        .eval("__readFixture()")
        .expect("selection rendered string probe should evaluate");

    assert_eq!(
        result,
        "style text line\nfunction x() { return 1; }\nPASS\n|Hell|ac|start  end|selectabletext||alpha beta gamma"
    );
}
#[test]
fn editable_range_deletion_reports_command_direction_after_collapsing() {
    let mut vm = new_storage_html_test_vm("https://range-delete-input.test/");
    let result = vm.eval(r##"
        (() => {
            const host = document.body.appendChild(document.createElement('div'));
            host.contentEditable = 'true';
            host.focus();
            const s = getSelection();
            const log = [];
            host.onbeforeinput = () => log.push('before');
            host.oninput = e => log.push([e.inputType,e.data === null,e.target === host,s.isCollapsed,s.focusOffset,host.textContent].join('/'));
            for (const [command, anchor, focus] of [['delete',3,1], ['forwardDelete',1,3]]) {
              host.textContent = 'abcde';
              s.setBaseAndExtent(host.firstChild,anchor,host.firstChild,focus);
              if (!document.execCommand(command)) return command;
            }
            s.setBaseAndExtent(host.firstChild,0,host.firstChild,1);
            s.deleteFromDocument();
            const expected = 'deleteContentBackward/true/true/true/1/ade,deleteContentForward/true/true/true/1/ade';
            return host.textContent === 'de' && log.join() === expected ? 'ok' : log.join();
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn selection_to_string_collapses_whitespace_inside_atomic_inlines() {
    let mut vm = new_parsed_test_vm(
        "https://selection-inline.test/",
        "<!doctype html><div></div>",
    );
    vm.eval(
        r#"
const selected = document.querySelector("div");
const selection = getSelection();
const range = document.createRange();
const selectMarkup = html => {
  selected.innerHTML = html;
  range.selectNodeContents(selected);
  selection.removeAllRanges();
  selection.addRange(range);
};
"#,
    )
    .unwrap();
    for display in ["inline-flex", "inline-block", "inline-grid"] {
        vm.eval(&format!(
            r#"selectMarkup("\n  <span>test<div style='display:{display}'><button> </button></div>;\n  </span>\n")"#
        )).unwrap();
        vm.publish_layout_for_test().unwrap();
        assert_eq!(vm.eval("String(selection)").unwrap(), "test;", "{display}");
        assert_eq!(vm.eval("String(range)").unwrap(), "\n  test ;\n  \n");
    }
    for (html, expected) in [
        ("a<button> b </button>c", "abc"),
        ("a <button> </button>b", "a b"),
        ("a<button style='white-space:pre'> </button>b", "a b"),
        ("a<button><br></button>b", "a\nb"),
        ("a<button style='display:block'></button>b", "ab"),
        ("a<button style='display:block'> </button>b", "a\nb"),
        (
            "a<span style='display:inline-flex'><button><i> </i></button></span>b",
            "a\nb",
        ),
        (
            "a<span style='display:inline-flex'><button><i hidden>x</i></button></span>b",
            "ab",
        ),
        (
            "a<span style='display:inline-block'> x <i>y</i> </span>b",
            "ax yb",
        ),
        (
            "a<span style='display:inline-flex'><span>x</span></span>b",
            "a\nx\nb",
        ),
        ("a<span>\n</span>b", "a b"),
        ("a<span style='white-space:pre-line'>\n</span>b", "a\nb"),
        ("a<span style='white-space:pre'>  </span> ", "a  "),
        ("a<br>\n  ", "a\n"),
        ("a&nbsp;<br>&nbsp;b", "a\u{a0}\n\u{a0}b"),
    ] {
        vm.eval(&format!("selectMarkup({html:?})")).unwrap();
        vm.publish_layout_for_test().unwrap();
        assert_eq!(vm.eval("String(selection)").unwrap(), expected, "{html:?}");
    }
}

#[test]
fn selection_only_applies_inert_attribute_to_html_elements() {
    let mut vm = new_storage_test_vm("https://selection-html-inert-namespace.test/");

    vm.eval(
        r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || html.appendChild(document.createElement('body'));
  const root = document.createElement('div');
  body.appendChild(root);
  const selection = getSelection();
  const mathml = 'http://www.w3.org/1998/Math/MathML';

  const selectedText = element => {
    selection.removeAllRanges();
    selection.selectAllChildren(element);
    return selection.toString();
  };
  const mathWithText = text => {
    const math = document.createElementNS(mathml, 'math');
    const mi = document.createElementNS(mathml, 'mi');
    mi.textContent = text;
    math.appendChild(mi);
    return { math, mi };
  };

  const own = mathWithText('math own');
  own.math.setAttribute('inert', '');
  own.mi.setAttribute('inert', '');
  root.appendChild(own.math);

  const nested = mathWithText('math ancestors');
  nested.math.setAttribute('inert', '');
  nested.mi.setAttribute('inert', '');
  root.appendChild(nested.math);

  const htmlChild = document.createElement('span');
  htmlChild.textContent = 'html child';
  htmlChild.inert = true;
  root.appendChild(htmlChild);

  const htmlAncestor = document.createElement('div');
  htmlAncestor.inert = true;
  const inherited = mathWithText('html ancestor');
  htmlAncestor.appendChild(inherited.math);
  root.appendChild(htmlAncestor);

globalThis.__readFixture = () => {
  return [
    selectedText(own.math),
    selectedText(nested.math),
    selectedText(htmlChild),
    selectedText(htmlAncestor)
  ].join('|');
};
})()
"#,
    )
    .expect("Selection inert namespace probe should evaluate");
    vm.publish_layout_for_test()
        .expect("publish prepared fixture");
    let result = vm
        .eval("__readFixture()")
        .expect("Selection inert namespace probe should evaluate");

    assert_eq!(result, "math own|math ancestors||");
}
#[test]
fn month_and_week_inputs_do_not_support_variable_length_selection() {
    let mut vm = new_storage_test_vm("https://forms-selection-temporal.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              function probe(callback) {
                try {
                  return String(callback());
                } catch (error) {
                  return 'throw:' + error.name;
                }
              }
              function summarize(type) {
                const input = document.createElement('input');
                input.type = type;
                input.value = type === 'month' ? '2026-05' : '2026-W20';
                const select = probe(() => input.select());
                const reads = [
                  input.selectionStart === null,
                  input.selectionEnd === null,
                  input.selectionDirection === null
                ].join(',');
                const writes = [
                  probe(() => { input.selectionStart = 0; }),
                  probe(() => { input.selectionEnd = 0; }),
                  probe(() => { input.selectionDirection = 'forward'; }),
                  probe(() => input.setSelectionRange(0, 0)),
                  probe(() => input.setRangeText('', 0, 0))
                ].join(',');
                return `${type}:${select}:${reads}:${writes}`;
              }
              return [summarize('month'), summarize('week')].join('|');
            })()
            "#,
        )
        .expect("temporal input selection APIs should match HTML selection applicability");

    assert_eq!(
        result,
        "month:undefined:true,true,true:throw:InvalidStateError,throw:InvalidStateError,throw:InvalidStateError,throw:InvalidStateError,throw:InvalidStateError|week:undefined:true,true,true:throw:InvalidStateError,throw:InvalidStateError,throw:InvalidStateError,throw:InvalidStateError,throw:InvalidStateError"
    );
}
#[test]
fn range_detach_is_a_no_op() {
    let mut vm = new_storage_test_vm("https://range-detach.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const r = document.createRange();
  if (typeof r.detach !== 'function') return 'no-detach';
  r.detach();
  return [
    r.startContainer === document,
    r.endContainer === document,
    r.startOffset,
    r.endOffset,
    r.collapsed,
  ].join(',');
})()
"#,
        )
        .expect("range detach should evaluate");
    assert_eq!(result, "true,true,0,0,true");
}
#[test]
fn range_point_comparison_uses_tree_root_not_owner_document() {
    let mut vm = new_storage_test_vm("https://range-native-root-comparison.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      return String(callback());
    } catch (error) {
      return `throw:${error && error.name}:${error && error.code}`;
    }
  };

  const left = document.createElement("div");
  const leftText = document.createTextNode("left");
  left.appendChild(leftText);
  const right = document.createElement("div");
  const rightText = document.createTextNode("right");
  right.appendChild(rightText);

  const leftRange = document.createRange();
  leftRange.setStart(leftText, 0);
  leftRange.setEnd(leftText, 2);
  const rightRange = document.createRange();
  rightRange.setStart(rightText, 0);
  rightRange.setEnd(rightText, 2);

  const sameRootRange = document.createRange();
  sameRootRange.setStart(left, 0);
  sameRootRange.setEnd(left, 1);

  const foreignDoc = document.implementation.createHTMLDocument("");
  const foreignText = foreignDoc.createTextNode("foreign");
  foreignDoc.body.appendChild(foreignText);
  const foreignRange = foreignDoc.createRange();
  foreignRange.setStart(foreignText, 1);
  foreignRange.setEnd(foreignText, 4);

  const doctype = document.implementation.createDocumentType("root", "", "");
  const doctypeDoc = document.implementation.createDocument(null, "root", doctype);
  const doctypeRange = doctypeDoc.createRange();
  doctypeRange.setStart(doctypeDoc, 0);
  doctypeRange.setEnd(doctypeDoc, 1);

  return [
    probe(() => leftRange.compareBoundaryPoints(Range.START_TO_START, rightRange)),
    leftRange.isPointInRange(rightText, 0),
    probe(() => leftRange.comparePoint(rightText, 0)),
    probe(() => sameRootRange.compareBoundaryPoints(Range.START_TO_END, leftRange)),
    sameRootRange.isPointInRange(leftText, 1),
    probe(() => sameRootRange.comparePoint(leftText, 1)),
    foreignRange.isPointInRange(foreignText, 2),
    probe(() => foreignRange.comparePoint(foreignText, 0)),
    probe(() => foreignRange.comparePoint(foreignText, 5)),
    probe(() => doctypeRange.isPointInRange(doctype, 0))
  ].join("|");
})()
"#,
        )
        .expect("Range native root comparison probe should evaluate");

    assert_eq!(
        result,
        "throw:WrongDocumentError:4|false|throw:WrongDocumentError:4|1|true|0|true|-1|1|throw:InvalidNodeTypeError:24"
    );
}
#[test]
fn cdata_split_text_preserves_cdata_node_type_and_updates_ranges() {
    let mut vm = new_storage_test_vm("https://cdata-split-text.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const xml = document.implementation.createDocument(null, "root");
              const cdata = xml.createCDATASection("abcd");
              xml.documentElement.appendChild(cdata);
              const range = xml.createRange();
              range.setStart(cdata, 3);
              range.setEnd(cdata, 4);
              const right = cdata.splitText(2);
              return [
                cdata.data,
                right.data,
                right.nodeType,
                right instanceof CDATASection,
                right instanceof Text,
                xml.documentElement.childNodes.length,
                range.startContainer === right,
                range.startOffset,
                range.endContainer === right,
                range.endOffset
              ].join("|");
            })()
            "#,
        )
        .expect("CDATA splitText regression probe should evaluate");

    assert_eq!(result, "ab|cd|4|true|true|2|true|1|true|2");
}

#[test]
fn splitting_cdata_across_a_surrogate_pair_preserves_the_xml_tree_and_code_units() {
    let mut vm = new_parsed_test_vm(
        "https://xml-cdata-split-utf16.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<root><end/></root>', 'application/xml');
  const root = doc.documentElement;
  const left = doc.createCDATASection('a\u{1f600}b');
  root.prepend(left);
  const right = left.splitText(2);
  return [
    right.nodeType === Node.CDATA_SECTION_NODE, right.ownerDocument === doc,
    left.data.charCodeAt(1), right.data.charCodeAt(0), left.nextSibling === right,
    right.nextSibling.localName, root.textContent === 'a\u{1f600}b',
  ].join('|');
})()
"#,
        )
        .expect("split XML CDATA inside a surrogate pair");
    assert_eq!(result, "true|true|55357|56832|true|end|true");
}

#[test]
fn partial_ranges_preserve_isolated_code_units_and_live_endpoints() {
    let mut vm = new_storage_html_test_vm("https://range-code-unit-slices.test/");
    let result = vm.eval(r##"
        (() => {
            for (const factory of ['createTextNode', 'createComment']) {
                for (const op of ['cloneContents', 'extractContents', 'deleteContents']) {
                    const node = document[factory]('a\ud83c\udf31b');
                    document.createElement('span').appendChild(node);
                    const range = document.createRange();
                    range.setStart(node, 2);
                    range.setEnd(node, 3);
                    const observer = document.createRange();
                    observer.setStart(node, 1);
                    observer.setEnd(node, 4);
                    const part = range[op]();
                    if (op !== 'deleteContents' && (part.childNodes.length !== 1 ||
                        part.firstChild.data !== '\udf31' || part.firstChild.nodeType !== node.nodeType))
                        return factory + ' fragment ' + op;
                    const clone = op === 'cloneContents';
                    if (node.data !== (clone ? 'a\ud83c\udf31b' : 'a\ud83cb') ||
                        range.startContainer !== node || range.startOffset !== 2 ||
                        range.endOffset !== (clone ? 3 : 2) ||
                        observer.startOffset !== 1 || observer.endOffset !== (clone ? 4 : 3))
                        return factory + ' mutation ' + op;
                }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn text_split_preserves_dom_string_utf16() {
    let mut vm = new_storage_html_test_vm("https://text-split-utf16.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body.appendChild(document.createElement('p'));
  const left = parent.appendChild(document.createTextNode('x😀y'));
  const tracked = document.createRange();
  tracked.setStart(left, 3);
  tracked.setEnd(left, 4);
  const right = left.splitText(2);

  const xml = document.implementation.createDocument(null, 'root', null);
  const cdata = xml.documentElement.appendChild(xml.createCDATASection('x😀y'));
  const cdataRight = cdata.splitText(2);

  const orphan = document.createTextNode('');
  orphan.data = 'a\uD800b';
  const orphanRight = orphan.splitText(1);

  return JSON.stringify([
    left.data === 'x\uD83D' && right.data === '\uDE00y',
    left.nextSibling === right && right.wholeText === 'x😀y',
    tracked.startContainer === right && tracked.startOffset === 1 &&
      tracked.endContainer === right && tracked.endOffset === 2,
    cdata.data === 'x\uD83D' && cdataRight.data === '\uDE00y' &&
      cdata.nextSibling === cdataRight,
    orphan.data === 'a' && orphanRight.data === '\uD800b' && orphanRight.parentNode === null,
  ]);
})()
"#,
        )
        .expect("splitText should keep both halves of the DOMString");
    assert_eq!(result, "[true,true,true,true,true]");
}

#[test]
fn selection_modify_normalizes_webidl_keywords_before_traversal() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            const el = document.body.appendChild(document.createElement('div'));
            el.contentEditable = 'true';
            el.innerHTML = 'abc<span>def</span>';
            el.focus();
            const s = getSelection();
            s.collapse(el.firstChild, 0);
            const fail = () => { throw new Error('unexpected public DOM hook'); };

            const first = el.firstChild;
            const conversions = [];
            const arg = value => ({toString() { conversions.push(value); return value; }});
            s.modify(arg('mOVE'), arg('FoRwArD'), arg('cHaRacTEr'));
            if (conversions.join() !== 'mOVE,FoRwArD,cHaRacTEr' || s.focusNode !== first || s.focusOffset !== 1) return false;
            s.modify('eXtEnD', 'RIGHT', 'CHARACTER');
            if (s.anchorOffset !== 1 || s.focusOffset !== 2 || s.toString() !== 'b') return false;
            s.modify('move', 'LEFT', 'Character');
            if (!s.isCollapsed || s.focusNode !== first || s.focusOffset !== 1) return false;
            s.collapse(first, first.length);
            for (const args of [['other','forward','character'], ['move','ahead','word'], ['move','forward','unknown'], ['move','forward',' character']]) {
                s.modify(...args);
                if (s.focusNode !== first || s.focusOffset !== first.length) return false;
            }
            return true;
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn range_insert_node_preserves_split_text_utf16() {
    let mut vm = new_storage_html_test_vm("https://range-insert-split-utf16.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body.appendChild(document.createElement('p'));
  const left = parent.appendChild(document.createTextNode('x😀y'));
  const range = document.createRange();
  range.setStart(left, 2);
  range.collapse(true);
  const marker = document.createComment('separator');
  range.insertNode(marker);
  return JSON.stringify([
    left.data === 'x\uD83D' && marker.nextSibling.data === '\uDE00y',
    left.nextSibling === marker && parent.childNodes.length === 3,
  ]);
})()
"#,
        )
        .expect("Range.insertNode should split text without replacing UTF-16 code units");
    assert_eq!(result, "[true,true]");
}

#[test]
fn svg_svg_element_deselect_all_clears_the_owner_document_selection() {
    let mut vm = new_parsed_test_vm(
        "https://svg-deselect-all.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const svgNamespace = "http://www.w3.org/2000/svg";
              const outer = document.createElementNS(svgNamespace, "svg");
              const inner = document.createElementNS(svgNamespace, "svg");
              const svgText = document.createElementNS(svgNamespace, "text");
              const htmlText = document.createElement("p");
              svgText.textContent = "SVG selection";
              htmlText.textContent = "HTML selection";
              inner.appendChild(svgText);
              outer.appendChild(inner);
              document.body.append(outer, htmlText);

              const descriptor = Object.getOwnPropertyDescriptor(
                SVGSVGElement.prototype,
                "deselectAll"
              );
              assert(!!descriptor, "deselectAll descriptor");
              assert(typeof descriptor.value === "function", "deselectAll function");
              assert(descriptor.value.name === "deselectAll", "deselectAll name");
              assert(descriptor.value.length === 0, "deselectAll length");
              assert(descriptor.enumerable && descriptor.writable && descriptor.configurable,
                "deselectAll descriptor flags");

              const selection = window.getSelection();
              const select = node => {
                const range = document.createRange();
                range.selectNodeContents(node);
                selection.removeAllRanges();
                selection.addRange(range);
                assert(selection.rangeCount === 1, "selection precondition");
              };

              outer.deselectAll();
              assert(selection.rangeCount === 0 && selection.isCollapsed,
                "empty selection stays empty");

              select(svgText);
              outer.deselectAll();
              assert(selection.rangeCount === 0 && selection.isCollapsed,
                "outer svg clears SVG selection");

              select(htmlText);
              inner.deselectAll();
              assert(selection.rangeCount === 0 && selection.isCollapsed,
                "inner svg clears selection outside its subtree");

              select(svgText);
              const originalDocumentGetSelection = document.getSelection;
              const originalRemoveAllRanges = Selection.prototype.removeAllRanges;
              document.getSelection = () => { throw new Error("observable getSelection call"); };
              Selection.prototype.removeAllRanges = () => {
                throw new Error("observable removeAllRanges call");
              };
              Object.defineProperty(outer, "ownerDocument", {
                value: null,
                configurable: true
              });
              Object.defineProperty(document, "defaultView", {
                value: null,
                configurable: true
              });
              try {
                outer.deselectAll();
              } finally {
                delete outer.ownerDocument;
                delete document.defaultView;
                document.getSelection = originalDocumentGetSelection;
                Selection.prototype.removeAllRanges = originalRemoveAllRanges;
              }
              assert(selection.rangeCount === 0, "deselectAll uses internal selection state");

              let borrowed = "returned";
              try {
                descriptor.value.call(document.createElement("div"));
              } catch (error) {
                borrowed = error && error.name;
              }
              assert(borrowed === "TypeError", "deselectAll receiver brand");

              const revoked = Proxy.revocable(outer, {});
              revoked.revoke();
              for (const receiver of [Object.create(outer), new Proxy(outer, {}), revoked.proxy]) {
                let caught;
                try { descriptor.value.call(receiver); } catch (error) { caught = error; }
                assert(caught instanceof TypeError, "deselectAll rejects forged and author Proxy receivers");
              }

              const frame = document.body.appendChild(document.createElement("iframe"));
              const child = frame.contentDocument;
              const childSvg = child.body.appendChild(child.createElementNS(svgNamespace, "svg"));
              const childText = childSvg.appendChild(child.createTextNode("child selection"));
              const childRange = child.createRange();
              childRange.selectNodeContents(childText);
              frame.contentWindow.getSelection().addRange(childRange);
              select(htmlText);
              descriptor.value.call(childSvg);
              assert(frame.contentWindow.getSelection().rangeCount === 0,
                "borrowed method clears the receiver document selection");
              assert(selection.rangeCount === 1,
                "borrowed method preserves the callee document selection");
              frame.remove();

              const detachedDocument = document.implementation.createHTMLDocument("");
              const detachedSvg = detachedDocument.createElementNS(svgNamespace, "svg");
              detachedSvg.deselectAll();
              return "ok";
            })()
            "#,
        )
        .expect("SVGSVGElement.deselectAll should evaluate");

    assert_eq!(result, "ok");
}

#[test]
fn range_document_type_preflight_preserves_partial_contents_and_live_boundaries() {
    let mut vm = new_storage_test_vm("https://range-doctype-preflight.test/");
    assert_eq!(
        vm.eval(
            r#"
    (() => {
      let cases = 0;
      for (const method of ['extractContents', 'cloneContents']) {
        for (const kind of ['document-start', 'partial-comment', 'same-container']) {
          const doc = document.implementation.createDocument(null, 'root',
            document.implementation.createDocumentType('root', '', ''));
          const root = doc.documentElement;
          root.appendChild(doc.createTextNode('abcd'));
          const text = root.firstChild;
          const comment = doc.createComment('before');
          doc.insertBefore(comment, doc.doctype);
          const doctype = doc.doctype;
          const children = Array.from(doc.childNodes);
          const range = doc.createRange();
          if (kind === 'partial-comment') range.setStart(comment, 2);
          else range.setStart(doc, 0);
          if (kind === 'same-container') range.setEnd(doc, 2);
          else range.setEnd(text, 2);
          const other = range.cloneRange();
          const boundaries = [range.startContainer, range.startOffset,
            range.endContainer, range.endOffset];
          const observer = new MutationObserver(() => {});
          observer.observe(doc, {subtree: true, childList: true, characterData: true});
          let error;
          try { range[method](); } catch (caught) { error = caught; }
          const label = method + '/' + kind;
          const check = (condition, detail) => {
            if (!condition) throw new Error(label + ': ' + detail);
          };
          check(error && error.name === 'HierarchyRequestError', 'expected hierarchy error');
          check(text.data === 'abcd' && comment.data === 'before', 'partial data changed');
          check(doc.doctype === doctype && doctype.parentNode === doc, 'doctype moved');
          check(root.parentNode === doc && text.parentNode === root, 'tree ownership changed');
          check(children.length === doc.childNodes.length &&
            children.every((node, index) => doc.childNodes[index] === node), 'children changed');
          for (const candidate of [range, other]) {
            check(candidate.startContainer === boundaries[0] &&
              candidate.startOffset === boundaries[1] &&
              candidate.endContainer === boundaries[2] &&
              candidate.endOffset === boundaries[3], 'live boundaries changed');
          }
          check(observer.takeRecords().length === 0, 'observable mutation before rejection');
          observer.disconnect();
          ++cases;
        }
      }
      return String(cases);
    })()
    "#
        )
        .unwrap(),
        "6"
    );
}

#[test]
fn editing_history_restores_inline_style_changes_without_observers() {
    let mut vm = new_parsed_test_vm(
        "https://editing-history.test/",
        "<!doctype html><div contenteditable></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const box = document.querySelector("div");
  const selection = getSelection();
  const failures = [];
  document.execCommand("styleWithCSS", false, "true");
  for (const [markup, expected] of [
    ['<s id="q">abc</s>', "underline line-through"],
    ['<span style="text-decoration:line-through">abc</span>', "underline line-through"],
    ['<span style="text-decoration:underline line-through">abc</span>', "line-through"],
    ['<span style="text-decoration:underline">abc</span>', null],
  ]) {
    box.innerHTML = markup;
    const target = box.firstChild;
    const text = target.firstChild;
    selection.setBaseAndExtent(text, 3, text, 0);
    if (!document.execCommand("underline") ||
        (expected === null ? box.innerHTML !== "abc" : target.style.textDecorationLine !== expected))
      failures.push([markup, "edit", box.innerHTML]);
    const changed = box.innerHTML;
    if (!document.queryCommandEnabled("undo") || !document.execCommand("undo") ||
        box.innerHTML !== markup || box.firstChild !== target ||
        selection.direction !== "backward" || selection.toString() !== "abc")
      failures.push([markup, "undo", box.innerHTML, selection.direction]);
    if (!document.execCommand("redo") || box.innerHTML !== changed ||
        selection.direction !== "backward" || selection.toString() !== "abc")
      failures.push([markup, "redo", box.innerHTML, selection.direction]);
  }
  return JSON.stringify(failures);
})()
            "#,
        )
        .unwrap();
    assert_eq!(result, "[]");
}

#[cfg(feature = "devtools")]
#[test]
fn backspace_after_select_all_deletes_the_native_editing_host_range() {
    let mut vm = new_parsed_test_vm(
        "https://select-all-backspace.test/",
        "<!doctype html><div contenteditable>one<b>二</b><br>three</div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div"), sel = getSelection(), events = [];
        host.focus();
        host.onbeforeinput = e => {
          events.push(e.type + ":" + e.inputType);
          if (events.length === 1) e.preventDefault();
        };
        host.oninput = e => events.push(e.type + ":" + e.inputType);
        sel.getRangeAt = Range.prototype.deleteContents = document.createTextNode = () => {
          events.push("unexpected script call");
        };
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "a", "KeyA", "", 2, false, false)
        .unwrap();
    let backspace = |vm: &mut StandaloneScriptVmHarness| {
        vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
            .unwrap();
    };
    backspace(&mut vm);
    assert_eq!(
        vm.eval("[host.textContent, sel.isCollapsed, ...events].join()")
            .unwrap(),
        "one二three,false,beforeinput:deleteContentBackward"
    );
    backspace(&mut vm);
    // The rich editor leaves one padding break for the empty caret line.
    assert_eq!(
        vm.eval("[host.innerHTML, sel.isCollapsed, sel.anchorNode === host, sel.anchorOffset, ...events.slice(1)].join()").unwrap(),
        "<br>,true,true,0,beforeinput:deleteContentBackward,input:deleteContentBackward"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn editing_host_keyboard_deletion_uses_the_live_caret_after_beforeinput() {
    let mut vm = new_parsed_test_vm(
        "https://editing-host-delete.test/",
        "<!doctype html><div contenteditable>ab😀c</div><p>outside</p>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div"), sel = getSelection(), edits = [];
        host.focus();
        sel.selectAllChildren(host);
        host.addEventListener("beforeinput", () => sel.collapse(host.firstChild, 4), {once:true});
        host.oninput = e => edits.push(e.inputType);
        "#,
    )
    .unwrap();
    for (key, expected) in [
        ("Backspace", "abc,2,deleteContentBackward"),
        ("Delete", "ab,2,deleteContentBackward,deleteContentForward"),
        ("Delete", "ab,2,deleteContentBackward,deleteContentForward"),
    ] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("[host.textContent, sel.anchorOffset, ...edits].join()")
                .unwrap(),
            expected
        );
    }
    vm.eval("sel.selectAllChildren(document.querySelector('p'))")
        .unwrap();
    vm.dispatch_key_event("keydown", "Backspace", "Backspace", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("[host.textContent, document.querySelector('p').textContent, edits.length].join()")
            .unwrap(),
        "ab,outside,2"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn select_all_shortcut_on_page_respects_keydown_and_selectstart_cancellation() {
    use moli_input::InputModifiers;

    for modifier in [InputModifiers::META, InputModifiers::CONTROL] {
        let mut vm = new_parsed_test_vm(
            "https://select-all-page.test/",
            "<!doctype html><main>First <span>last</span></main>",
        );
        vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
        vm.eval(
            r#"
            const sel = getSelection();
            let starts = 0;
            document.addEventListener("keydown", e => e.preventDefault(), { once: true });
            document.addEventListener("selectstart", e => {
                if (++starts === 1) e.preventDefault();
            });
            "#,
        )
        .unwrap();
        let select_all = |vm: &mut StandaloneScriptVmHarness| {
            vm.dispatch_key_event("keydown", "a", "KeyA", "", modifier.bits(), false, false)
                .unwrap();
        };
        select_all(&mut vm);
        assert_eq!(vm.eval("[starts, sel.rangeCount].join()").unwrap(), "0,0");
        select_all(&mut vm);
        assert_eq!(vm.eval("[starts, sel.rangeCount].join()").unwrap(), "1,0");
        select_all(&mut vm);
        assert_eq!(
            vm.eval("[starts, sel.anchorNode === document.body, String(sel)].join()")
                .unwrap(),
            "2,true,First last"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn select_all_shortcut_stays_in_the_focused_editor_or_modal_dialog() {
    let mut vm = new_parsed_test_vm(
        "https://select-all-focus.test/",
        r#"<!doctype html>Outside<input id="field" value="abc">
        <div id="editor" contenteditable>Inside</div><dialog id="modal">Dialog</dialog>"#,
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    for (setup, check, expected) in [
        (
            "field.focus()",
            // The input owns the selected text. Its public DOM range stays collapsed
            // just before the input, without selecting the surrounding document.
            r#"(() => {
                const sel = getSelection();
                return [field.selectionStart, field.selectionEnd, sel.rangeCount,
                        sel.isCollapsed, sel.anchorNode === document.body, sel.anchorOffset,
                        String(sel)].join();
            })()"#,
            "0,3,1,true,true,1,abc",
        ),
        ("editor.focus()", "String(getSelection())", "Inside"),
        ("modal.showModal()", "String(getSelection())", "Dialog"),
    ] {
        vm.eval(setup).unwrap();
        vm.dispatch_key_event(
            "keydown",
            "a",
            "KeyA",
            "",
            moli_input::InputModifiers::META.bits(),
            false,
            false,
        )
        .unwrap();
        assert_eq!(vm.eval(check).unwrap(), expected, "{setup}");
    }
}

#[cfg(feature = "devtools")]
#[test]
fn select_all_start_precedes_keyboard_selection() {
    let mut vm = new_parsed_test_vm(
        "https://select-all-key.test/",
        "<!doctype html><div contenteditable>abc</div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector("div"), sel = getSelection();
        host.focus();
        sel.collapse(host.firstChild, 1);
        const events = [];
        document.addEventListener("selectstart", e => {
          events.push([e.target === host, e.bubbles, e.cancelable, e.composed, e.isTrusted,
                       sel.anchorNode === host.firstChild, sel.anchorOffset].join());
          if (events.length === 1) e.preventDefault();
        });
        document.createRange = sel.addRange = sel.removeAllRanges = () => {
          throw new Error("unexpected script call");
        };
        "#,
    )
    .unwrap();
    let select_all = |vm: &mut StandaloneScriptVmHarness| {
        vm.dispatch_key_event("keydown", "a", "KeyA", "", 2, false, false)
            .unwrap();
    };
    select_all(&mut vm);
    assert_eq!(
        vm.eval("[...events, sel.isCollapsed, sel.anchorOffset].join()")
            .unwrap(),
        "true,true,true,false,true,true,1,true,1"
    );
    select_all(&mut vm);
    assert_eq!(
        vm.eval("[events.length, sel.toString()].join()").unwrap(),
        "2,abc"
    );
    vm.eval("sel.setBaseAndExtent(host.firstChild, 2, host.firstChild, 1)")
        .unwrap();
    select_all(&mut vm);
    assert_eq!(
        vm.eval("[events.length, sel.toString()].join()").unwrap(),
        "2,abc"
    );
}

#[test]
fn select_all_start_honors_command_listeners() {
    let mut vm = new_parsed_test_vm(
        "https://select-all-command.test/",
        "<!doctype html><div contenteditable>abc</div><div contenteditable>other</div>",
    );
    vm.eval(
        r#"
        const [host, other] = document.querySelectorAll("div"), sel = getSelection();
        host.focus();
        sel.collapse(host, 0);
        const events = [];
        host.addEventListener("selectstart", e => {
          events.push(e.target === host);
          if (events.length === 1) host.append("def");
          else other.focus();
        });
        const select = () => document.execCommand("selectAll");
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval(r#"
          const enabled = document.queryCommandEnabled("selectAll"), before = events.length;
          const handled = select(), range = sel.getRangeAt(0);
          [enabled, before, handled, events, range.startContainer === host, range.startOffset,
           range.endContainer === host, range.endOffset, host.childNodes.length, range.toString()].join()
        "#).unwrap(),
        "true,0,true,true,true,0,true,2,2,abcdef"
    );
    assert_eq!(
        vm.eval("sel.collapse(host, 0); sel.selectAllChildren(host); events.length")
            .unwrap(),
        "1"
    );
    assert_eq!(
        vm.eval("sel.collapse(host, 0); [select(), events.length, document.activeElement === other, sel.isCollapsed].join()").unwrap(),
        "true,2,true,true"
    );
}

#[test]
fn select_all_start_respects_control_selection() {
    let mut vm = new_parsed_test_vm(
        "https://select-all-control-event.test/",
        "<!doctype html><textarea>abc</textarea>",
    );
    vm.eval(
        r#"
        const field = document.querySelector("textarea");
        field.focus();
        const unexpected = () => { throw new Error("unexpected script call"); };
        const setRange = field.setSelectionRange.bind(field);
        document.getSelection = field.setSelectionRange = unexpected;
        const select = () => document.execCommand("selectAll");
        let starts = 0;
        field.addEventListener("selectstart", event => {
          ++starts;
          event.preventDefault();
        });
        setRange(1, 1);
        const report = () => [select(), starts, field.selectionStart, field.selectionEnd].join();
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("report()").unwrap(), "true,1,1,1");
    assert_eq!(vm.eval("setRange(1, 2); report()").unwrap(), "true,1,0,3");
    assert_eq!(
        vm.eval("setRange(1, 1); field.select(); starts").unwrap(),
        "1"
    );
    assert_eq!(vm.eval("field.value = ''; report()").unwrap(), "true,1,0,0");
}

#[test]
fn selection_serializes_block_boundaries_without_mutating_the_range() {
    let mut vm = new_storage_html_test_vm("https://selection-block-separators.test/");
    vm.eval(
        r##"
            const box = document.createElement('div');
            document.body.appendChild(box);
            box.innerHTML = '<div>alpha</div><div>beta<span>!</span></div><p>gamma</p><p>delta</p>';
    "##,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    let result = vm.eval(r##"
        (() => {
            const box = document.body.firstElementChild;
            const range = document.createRange();
            range.selectNodeContents(box);
            const selection = getSelection();
            selection.removeAllRanges();
            selection.addRange(range);
            if (String(range) !== 'alphabeta!gammadelta') return 'range';
            if (String(selection) !== 'alpha\nbeta!\ngamma\n\ndelta') return JSON.stringify(String(selection));
            range.setEnd(box.children[1].firstChild, 2);
            if (String(selection) !== 'alpha\nbe' || String(range) !== 'alphabe') return 'boundary';
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[cfg(feature = "devtools")]
#[test]
fn editing_history_keyboard_shortcuts_are_cancelable_and_restore_edits() {
    let accelerator = if cfg!(target_os = "macos") { 4 } else { 2 };
    for markup in [
        "<!doctype html><div contenteditable></div>",
        "<!doctype html><textarea></textarea>",
    ] {
        let mut vm = new_parsed_test_vm("https://history-keys.test/", markup);
        vm.eval(
            r#"
          const editor = document.body.firstChild;
          editor.focus();
          const log = [];
          const report = () => [editor.value ?? editor.textContent, ...log.splice(0)].join("|");
          for (const type of ["beforeinput", "input"]) {
            editor.addEventListener(type, event => {
              if (event.inputType.startsWith("history")) {
                log.push([event.type, event.inputType, event.isTrusted, event.cancelable,
                          event.data === null, event.getTargetRanges().length].join());
              }
            });
          }
        "#,
        )
        .unwrap();
        let press = |vm: &mut StandaloneScriptVmHarness, modifiers| {
            vm.dispatch_key_event("keydown", "z", "KeyZ", "", modifiers, false, false)
                .unwrap();
            vm.eval("report()").unwrap()
        };
        assert_eq!(press(&mut vm, accelerator), "");
        vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
            .unwrap();
        vm.eval(r#"editor.addEventListener("keydown", e => e.preventDefault(), { once: true })"#)
            .unwrap();
        assert_eq!(press(&mut vm, accelerator), "x");
        vm.eval(
            r#"editor.addEventListener("beforeinput", e => e.preventDefault(), { once: true })"#,
        )
        .unwrap();
        assert_eq!(
            press(&mut vm, accelerator),
            "x|beforeinput,historyUndo,true,true,true,0"
        );
        assert_eq!(
            press(&mut vm, accelerator),
            "|beforeinput,historyUndo,true,true,true,0|input,historyUndo,true,false,true,0"
        );
        assert_eq!(
            press(&mut vm, accelerator | 8),
            "x|beforeinput,historyRedo,true,true,true,0|input,historyRedo,true,false,true,0"
        );
        #[cfg(not(target_os = "macos"))]
        {
            press(&mut vm, accelerator);
            vm.dispatch_key_event("keydown", "y", "KeyY", "", accelerator, false, false)
                .unwrap();
            assert_eq!(
                vm.eval("report()").unwrap(),
                "x|beforeinput,historyRedo,true,true,true,0|input,historyRedo,true,false,true,0"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn editing_history_keyboard_shortcuts_respect_focus_changes() {
    let mut vm = new_parsed_test_vm(
        "https://history-focus.test/",
        "<!doctype html><div contenteditable>a</div><div contenteditable>b</div><input>",
    );
    vm.eval(r#"
        const [first, second] = document.querySelectorAll("div"), field = document.querySelector("input");
        for (const editor of [first, second]) {
          editor.focus();
          getSelection().collapse(editor.firstChild, 1);
          document.execCommand("insertText", false, "x");
        }
        second.addEventListener("beforeinput", () => field.focus(), { once: true });
        const report = () => [first.textContent, second.textContent, field.value].join();
    "#).unwrap();
    let undo = |vm: &mut StandaloneScriptVmHarness| {
        let accelerator = if cfg!(target_os = "macos") { 4 } else { 2 };
        vm.dispatch_key_event("keydown", "z", "KeyZ", "", accelerator, false, false)
            .unwrap();
        vm.eval("report()").unwrap()
    };
    assert_eq!(undo(&mut vm), "ax,bx,");
    assert_eq!(vm.eval("document.activeElement === field").unwrap(), "true");
    vm.eval("second.focus(); second.textContent = ''").unwrap();
    assert_eq!(undo(&mut vm), "ax,,");
    vm.eval("first.focus()").unwrap();
    assert_eq!(undo(&mut vm), "a,,");
}

#[test]
fn selection_direction_clears_when_text_edits_collapse_both_boundaries() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const text = document.body.appendChild(document.createTextNode('abcde'));
            const s = getSelection();
            for (const [anchor, focus, direction] of [[1, 4, 'forward'], [4, 1, 'backward']]) {
                text.data = 'abcde';
                s.setBaseAndExtent(text, anchor, text, focus);
                if (s.direction !== direction) return false;
                text.deleteData(1, 3);
                if (!s.isCollapsed || s.anchorOffset !== 1 || s.direction !== 'none') return false;
            }
            return true;
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn live_range_boundaries_track_text_edits_and_both_sides_of_a_split() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            const host = document.createElement('div');
            host.innerHTML = '<i></i>abcde<b></b>';
            document.body.appendChild(host);
            const text = host.childNodes[1];
            const around = document.createRange();
            around.selectNode(text);
            const inner = document.createRange();
            inner.setStart(text, 1);
            inner.setEnd(text, 4);
            const tail = text.splitText(1);
            if (inner.startContainer !== text || inner.startOffset !== 1 ||
                inner.endContainer !== tail || inner.endOffset !== 3 ||
                around.startOffset !== 1 || around.endOffset !== 3) return false;
            tail.replaceData(1, 1, 'XY');
            if (inner.endOffset !== 4) return false;
            tail.deleteData(2, 2);
            return inner.endOffset === 2 && inner.toString() === 'bX' && around.toString() === 'abXe';
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_typing_past_a_link_preserves_only_the_linked_prefix() {
    let mut vm = new_parsed_test_vm(
        "https://typing-past-a-link.test/",
        r#"<!doctype html><div contenteditable><p><a href="x">abc</a><a href="x">def</a></p></div>"#,
    );
    vm.eval(
        r#"
        const editor = document.querySelector("div");
        editor.focus();
        const [left, right] = editor.querySelectorAll("a");
        getSelection().setBaseAndExtent(left.firstChild, 1, right.firstChild, 2);
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("editor.innerHTML").unwrap(),
        r#"<p><a href="x">a</a>x<a href="x">f</a></p>"#
    );
    assert_eq!(
        vm.eval(
            "getSelection().anchorNode === left.nextSibling && getSelection().anchorOffset === 1"
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn editing_history_restores_text_control_values_and_directional_selections() {
    let mut vm = new_parsed_test_vm(
        "https://control-history.test/",
        "<!doctype html><input><input type=password><textarea></textarea>",
    );
    let result = vm
        .eval(
            r#"
        [...document.querySelectorAll("input,textarea")].map(control => {
          const events = [];
          control.focus();
          control.value = "a😀bc";
          control.setSelectionRange(1, 3, "backward");
          control.onbeforeinput = () => events.push("beforeinput");
          control.oninput = e => {
            events.push([e.inputType, e.target === control, e.data === null,
                         control.value, control.selectionStart, control.selectionEnd,
                         control.selectionDirection].join("/"));
          };
          const exec = name => document.queryCommandEnabled(name) && document.execCommand(name);
          if (!exec("delete") || !exec("undo") || !exec("redo") ||
              document.queryCommandEnabled("redo")) return "unexpected history state";
          return events.join("|");
        }).join(",")
    "#,
        )
        .unwrap();
    let expected = concat!(
        "deleteContentBackward/true/true/abc/1/1/none|",
        "historyUndo/true/true/a😀bc/1/3/backward|",
        "historyRedo/true/true/abc/1/1/none"
    );
    assert_eq!(result, [expected; 3].join(","));
}

#[test]
fn editing_history_keeps_controls_independent_and_discards_obsolete_edits() {
    let mut vm = new_parsed_test_vm(
        "https://control-history-branches.test/",
        "<!doctype html><form><input value=aaa><textarea>xy</textarea></form>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const first = document.querySelector("input");
          const second = document.querySelector("textarea");
          const exec = (command, value) => document.execCommand(command, false, value);
          const empty = name => !document.queryCommandEnabled(name) && !exec(name);
          first.focus();
          first.setSelectionRange(1, 1);
          const tail = first.createValueRange(2, 3);
          if (!exec("insertText", "a") || tail.startOffset !== 3 ||
              !exec("undo") || first.value !== "aaa" || tail.startOffset !== 2 ||
              !exec("redo") || tail.startOffset !== 3) return "live range";
          second.focus();
          if (!empty("undo") || !empty("redo")) return "other field";
          second.setSelectionRange(1, 1);
          if (!exec("insertLineBreak") || !exec("insertText", "Z") ||
              !exec("undo") || second.value !== "x\ny" ||
              !exec("undo") || second.value !== "xy" ||
              !exec("redo") || second.value !== "x\ny") return "multiline";
          if (!exec("insertText", "!") || !empty("redo")) return "new branch";
          first.focus();
          if (!exec("undo") || first.value !== "aaa") return "refocus";
          first.value = "changed";
          if (!empty("redo") || !empty("undo")) return "script";
          second.focus();
          second.readOnly = true;
          if (!empty("undo")) return "readonly";
          second.readOnly = false;
          if (!exec("undo") || second.value !== "x\ny") return "editable again";
          first.form.reset();
          if (!empty("undo") || !empty("redo")) return "reset";
          first.focus();
          first.oninput = () => { first.value = "listener"; };
          if (!exec("insertText", "a") || first.value !== "listener" ||
              !empty("undo") || !empty("redo")) return "input handler";
          return "ok";
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn editing_history_isolates_control_edits_from_the_document() {
    let mut vm = new_parsed_test_vm(
        "https://control-history-focus.test/",
        "<!doctype html><div contenteditable>abc</div><input>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const editor = document.querySelector("div");
          const field = document.querySelector("input");
          const insert = text => document.execCommand("insertText", false, text);
          const undo = () => document.execCommand("undo");
          editor.focus();
          getSelection().collapse(editor.firstChild, 3);
          if (!insert("!") || editor.textContent !== "abc!") return "rich edit";
          field.focus();
          if (document.queryCommandEnabled("undo") || undo()) return "wrong editor";
          if (!insert("x") || !undo() || field.value !== "") return "control undo";
          field.remove();
          document.body.append(field);
          field.focus();
          if (document.queryCommandEnabled("redo") || document.execCommand("redo"))
            return "stale edit";
          editor.focus();
          if (!undo() || editor.textContent !== "abc") return "document undo";
          return "ok";
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn editing_commands_do_not_target_another_documents_focused_control() {
    let mut vm = new_parsed_test_vm(
        "https://editing.test/",
        "<!doctype html><iframe></iframe><iframe></iframe>",
    );
    let result = vm.eval(r#"
        (() => {
            const [a, b] = Array.from(document.querySelectorAll('iframe'), f => f.contentDocument);
            const detached = document.implementation.createHTMLDocument();
            for (const [source, other] of [[document, a], [a, document], [a, b], [document, detached]]) {
                for (const tag of ['input', 'textarea', 'div']) {
                    const node = source.body.appendChild(source.createElement(tag));
                    const rich = tag === 'div';
                    if (rich) {
                        node.contentEditable = 'true';
                        node.textContent = 'ABCD';
                        node.focus();
                        source.getSelection().setBaseAndExtent(node.firstChild, 1, node.firstChild, 3);
                    } else {
                        node.value = 'ABCD';
                        node.focus();
                        node.setSelectionRange(1, 3);
                    }
                    let events = 0;
                    node.oninput = node.onbeforeinput = () => events++;
                    if (source.activeElement !== node) return 'focus ' + tag;
                    for (const cmd of ['insertText', 'insertHTML', 'delete', 'forwardDelete']) {
                        if (other.queryCommandEnabled(cmd) || other.execCommand(cmd, false, 'X') ||
                            Document.prototype.execCommand.call(other, cmd, false, 'X') ||
                            (rich ? node.textContent : node.value) !== 'ABCD' || events)
                            return tag + ' ' + cmd;
                    }
                    if (!Document.prototype.execCommand.call(source, 'delete') ||
                        (rich ? node.textContent : node.value) !== 'AD' || events !== 1)
                        return 'local delete ' + tag;
                    node.remove();
                    source.getSelection().removeAllRanges();
                }
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn insert_text_rechecks_the_command_document_after_script_callbacks() {
    let mut vm = new_parsed_test_vm(
        "https://editing.test/",
        "<!doctype html><input><iframe></iframe>",
    );
    let result = vm
        .eval(
            r#"
        const field = document.querySelector('input');
        const child = document.querySelector('iframe').contentDocument;
        const other = child.body.appendChild(child.createElement('textarea'));
        field.focus();
        const moved = document.execCommand('insertText', false, {
            toString() { other.focus(); return 'wrong'; }
        });
        field.focus();
        const adopted = document.execCommand('insertText', false, {
            toString() { child.body.appendChild(field); return 'wrong'; }
        });
        JSON.stringify([moved, adopted, field.ownerDocument === child, field.value, other.value])
    "#,
        )
        .unwrap();
    assert_eq!(result, r#"[false,false,true,"",""]"#);
}

#[cfg(feature = "devtools")]
#[test]
fn typing_rechecks_the_control_document_after_beforeinput() {
    let mut vm = new_parsed_test_vm(
        "https://editing.test/",
        "<!doctype html><input><iframe></iframe>",
    );
    vm.eval(
        r#"
        const field = document.querySelector('input');
        const child = document.querySelector('iframe').contentDocument;
        const events = [];
        field.onbeforeinput = e => {
            events.push(e.type);
            child.body.appendChild(field);
        };
        field.oninput = e => events.push(e.type);
        field.focus();
    "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([events, field.ownerDocument === child, field.value])")
            .unwrap(),
        r#"[["beforeinput"],true,""]"#
    );
}

#[test]
fn deletion_commands_require_an_editable_selection_but_selection_api_does_not() {
    let mut vm = new_parsed_test_vm(
        "https://editing.test/",
        "<!doctype html><main>app</main><footer>tail</footer>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const s = getSelection(), body = document.body;
            const original = body.innerHTML;
            for (const cmd of ['delete', 'forwardDelete']) {
                for (const select of [
                    () => document.execCommand('selectAll'),
                    () => s.selectAllChildren(body.firstChild),
                    () => s.collapse(body, 0),
                    () => s.collapse(body, 1),
                ]) {
                    select();
                    if (document.queryCommandEnabled(cmd) || document.execCommand(cmd) ||
                        body.innerHTML !== original) return cmd;
                }
            }
            s.selectAllChildren(body.lastChild);
            s.deleteFromDocument();
            return body.innerHTML;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "<main>app</main><footer></footer>");
}

#[test]
fn deletion_respects_editing_boundaries_and_document_design_mode() {
    let mut vm = new_parsed_test_vm(
        "https://editing.test/",
        "<!doctype html><main contenteditable>abc<span contenteditable=false>fixed</span></main><p>xyz</p>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const host = document.querySelector('main'), end = document.querySelector('p');
            host.focus();
            const s = getSelection();
            s.setBaseAndExtent(host.firstChild, 1, end.firstChild, 1);
            if (document.execCommand('delete')) return 'cross-boundary';
            for (const mode of ['off', 'on']) {
                document.designMode = mode;
                s.selectAllChildren(host.lastChild);
                if (document.execCommand('delete')) return 'read-only descendant';
            }
            s.setBaseAndExtent(end.firstChild, 1, end.firstChild, 2);
            if (!document.execCommand('delete')) return 'designMode';
            return document.body.textContent;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "abcfixedxz");
}

#[test]
fn editing_history_leaves_author_input_handler_mutations_in_place() {
    let mut vm = new_storage_html_test_vm("https://editing-history.test/");
    assert_eq!(
        vm.eval(
            r#"
            (() => {
              const editor = document.createElement('div');
              editor.contentEditable = 'true';
              editor.textContent = 'abc';
              document.body.append(editor);
              const text = editor.firstChild;
              const sibling = document.createElement('i');
              sibling.textContent = 'script';
              const selection = document.getSelection();
              selection.collapse(text, 3);
              const events = [];
              editor.addEventListener('input', event => {
                events.push(event.inputType);
                if (event.inputType === 'insertText') editor.append(sibling);
              });
              const inserted = document.execCommand('insertText', false, '!');
              const undone = document.queryCommandEnabled('undo') && document.execCommand('undo');
              const preserved = editor.firstChild === text && editor.lastChild === sibling
                && editor.innerHTML === 'abc<i>script</i>'
                && selection.anchorNode === text && selection.anchorOffset === 3;
              const redone = document.queryCommandEnabled('redo') && document.execCommand('redo');
              const restored = editor.innerHTML === 'abc!<i>script</i>'
                && editor.lastChild === sibling && selection.anchorOffset === 4;
              return JSON.stringify([inserted, undone, preserved, redone, restored, events]);
            })()
            "#,
        )
        .unwrap(),
        r#"[true,true,true,true,true,["insertText","historyUndo","historyRedo"]]"#,
    );
}
