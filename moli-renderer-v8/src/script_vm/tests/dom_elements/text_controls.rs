use super::*;

#[test]
fn text_control_values_follow_the_receiver_across_document_realms() {
    let mut vm = new_parsed_test_vm(
        "https://text-control-values.test/",
        "<!doctype html><body><iframe id=child></iframe>",
    );
    let result = vm
        .eval(include_str!("text_control_value_realms.js"))
        .unwrap();
    assert_eq!(
        result,
        "true",
        "{}",
        vm.eval("JSON.stringify({errors:__uiEventResults.errors,failures:__uiEventResults.rows.filter(row=>Object.values(row.checks).some(value=>value!==true))})").unwrap()
    );
}

#[test]
fn input_default_indeterminate_reflects_until_overridden_and_clones_the_override() {
    let mut vm = new_storage_html_test_vm("https://forms-default-indeterminate.test/");
    let result = vm.eval(r#"
        (() => {
            for (const doc of [document, document.implementation.createHTMLDocument()]) {
                const box = doc.createElement('input');
                box.type = 'checkbox';
                if (Object.hasOwn(box, 'defaultIndeterminate') || box.defaultIndeterminate !== false)
                    return 'prototype';
                box.setAttributeNS('urn:test', 'x:defaultindeterminate', '');
                if (box.defaultIndeterminate || box.indeterminate) return 'namespace';
                box.checked = true;
                box.defaultIndeterminate = true;
                if (!box.indeterminate || box.getAttribute('defaultindeterminate') !== '') return 'reflect';
                const clean = box.cloneNode();
                clean.defaultIndeterminate = false;
                if (clean.indeterminate || !box.indeterminate) return 'clean clone';
                clean.defaultChecked = true;
                clean.defaultChecked = false;
                if (!clean.checked) return 'checked clone';
                for (const value of [false, true]) {
                    clean.defaultIndeterminate = value;
                    clean.indeterminate = value;
                    const dirty = clean.cloneNode();
                    dirty.defaultIndeterminate = !value;
                    if (dirty.indeterminate !== value || dirty.defaultIndeterminate === value)
                        return 'dirty clone';
                }
            }
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn checkbox_default_indeterminate_tracks_activation_and_form_reset() {
    let mut vm = new_parsed_test_vm(
        "https://forms-default-indeterminate-reset.test/",
        r#"<style>span {color:red} input:indeterminate + span {color:green}</style>
           <form id=f></form><input form=f type=checkbox defaultindeterminate="false"><span></span>"#,
    );
    let result = vm.eval(r#"
        (() => {
            const box = document.querySelector('input');
            const form = box.form;
            const style = getComputedStyle(box.nextElementSibling);
            function check(mixed, checked) {
                if (box.indeterminate !== mixed || box.checked !== checked) throw Error('input state');
                if (box.matches(':indeterminate') !== mixed) throw Error('selector');
                return style.color;
            }
            const colors = [check(true, false)];
            box.removeAttribute('defaultindeterminate');
            colors.push(check(false, false));
            box.defaultIndeterminate = true;
            box.onclick = event => event.preventDefault();
            box.click();
            box.defaultIndeterminate = false;
            colors.push(check(true, false));
            form.reset();
            colors.push(check(false, false));
            box.defaultIndeterminate = true;
            colors.push(check(true, false));
            box.onclick = null;
            box.click();
            box.defaultChecked = false;
            form.addEventListener('reset', e => e.preventDefault(), { once: true });
            form.reset();
            colors.push(check(false, true));
            form.reset();
            colors.push(check(true, false));
            return colors.join('|');
        })()
    "#).unwrap();
    let mixed = "rgb(0, 128, 0)";
    let clear = "rgb(255, 0, 0)";
    assert_eq!(
        result,
        [mixed, clear, mixed, clear, mixed, clear, mixed].join("|")
    );
}

#[test]
fn cloned_and_imported_inputs_preserve_dirty_values_and_checkedness() {
    let mut vm = new_storage_html_test_vm("https://input-clone.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const other = document.implementation.createHTMLDocument();
            for (const attached of [false, true]) {
                const text = document.createElement('input');
                const box = document.createElement('input');
                box.type = 'checkbox';
                if (attached) document.body.append(text, box);
                text.defaultValue = 'start';
                text.value = 'edited';
                box.checked = true;
                box.indeterminate = true;
                for (const clone of [el => el.cloneNode(), el => other.importNode(el, true)]) {
                    const field = clone(text);
                    if (field.defaultValue !== 'start' || field.value !== 'edited') return 'value';
                    field.defaultValue = 'next';
                    if (field.value !== 'edited') return 'dirty value';
                    const copy = clone(box);
                    if (!copy.checked || copy.defaultChecked || !copy.indeterminate) return 'state';
                    copy.defaultChecked = true;
                    copy.defaultChecked = false;
                    if (!copy.checked) return 'dirty checkedness';
                    copy.checked = copy.indeterminate = false;
                    if (!box.checked || !box.indeterminate) return 'shared';
                }
            }
            return 'ok';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn textarea_reset_reads_the_latest_direct_text_children() {
    let mut vm = new_parsed_test_vm("https://elements.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r###"
    (() => {

        const form = document.createElement('form');
        const field = document.createElement('textarea');
        form.appendChild(field);
        document.body.appendChild(form);
        const first = document.createTextNode('left');
        const nested = document.createElement('span');
        nested.textContent = 'ignored';
        field.append(first, document.createComment('skip'), nested, 'right');
        field.value = 'edited';
        first.data = 'new';
        if (field.defaultValue !== 'newright' || field.value !== 'edited') return 'dirty';
        form.reset();
        if (field.value !== field.defaultValue || field.value !== 'newright') return 'reset';
        field.value = 'second edit';
        first.remove();
        form.reset();
        return field.value === 'right' ? 'ok' : field.value;
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn textarea_default_value_preserves_dirty_values_equal_to_defaults() {
    let mut vm = new_parsed_test_vm(
        "https://textarea-default-value-dirty.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const rows = [];
  for (const mode of ['detached', 'connected', 'inert']) {
    for (const initial of ['a', 'line1\r\nline2', '']) {
      const doc = mode === 'inert' ? document.implementation.createHTMLDocument('') : document;
      const textarea = doc.createElement('textarea');
      if (mode === 'connected') doc.body.append(textarea);
      textarea.textContent = initial;
      textarea.value = initial.replace(/\r\n?/g, '\n');
      textarea.defaultValue = 'new\r\ndefault';
      const first = [textarea.value, textarea.defaultValue, textarea.textContent];
      textarea.defaultValue = 'later';
      const second = [textarea.value, textarea.defaultValue];
      const cloned = [false, true].map(deep => {
        const clone = textarea.cloneNode(deep);
        clone.defaultValue = 'clone';
        return [clone.value, clone.defaultValue];
      });
      textarea.value = '';
      textarea.defaultValue = 'cleared';
      const cleared = [textarea.value, textarea.defaultValue];
      rows.push({mode, initial, first, second, cloned, cleared});
      textarea.remove();
    }
  }
  return JSON.stringify(rows);
})()
"#,
        )
        .unwrap();
    let mut expected = Vec::new();
    for mode in ["detached", "connected", "inert"] {
        for (initial, value) in [("a", "a"), ("line1\r\nline2", "line1\nline2"), ("", "")] {
            expected.push(serde_json::json!({
                "mode": mode,
                "initial": initial,
                "first": [value, "new\r\ndefault", "new\r\ndefault"],
                "second": [value, "later"],
                "cloned": [[value, "clone"], [value, "clone"]],
                "cleared": ["", "cleared"]
            }));
        }
    }
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::Value::Array(expected)
    );
}

#[test]
fn textarea_default_value_preserves_values_set_by_removal_reactions() {
    let mut vm = new_parsed_test_vm(
        "https://textarea-default-value-reactions.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const textarea = document.createElement('textarea');
  document.body.append(textarea);
  textarea.textContent = 'a';
  customElements.define('x-default-value-child', class extends HTMLElement {
    disconnectedCallback() { textarea.value = 'callback'; }
  });
  textarea.appendChild(document.createElement('x-default-value-child'));
  textarea.defaultValue = 'new';
  return JSON.stringify([textarea.value, textarea.defaultValue, textarea.textContent]);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, r#"["callback","new","new"]"#);
}

#[test]
fn character_data_constructors_parse_webidl_data() {
    let mut vm = new_storage_test_vm("https://character-data-constructors.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const text = new Text('hello');
              const emptyText = new Text();
              const comment = new Comment(null);
              return [
                text.data,
                emptyText.data,
                comment.data
              ].join('|');
            })()
            "#,
        )
        .expect("Text and Comment constructors should parse WebIDL data");

    assert_eq!(result, "hello||null");
}
#[test]
fn character_data_methods_parse_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://character-data-methods.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const text = document.createTextNode('abcdef');
              function probe(callback) {
                try {
                  return callback();
                } catch (error) {
                  return 'throw:' + error.name;
                }
              }
              text.appendData(null);
              text.insertData('1', 'X');
              text.deleteData(2, '2');
              text.replaceData(0, 1, undefined);
              const slice = text.substringData(1, 4);
              return [
                text.data,
                slice,
                probe(() => text.substringData(99, 1)),
                probe(() => text.appendData(Symbol()))
              ].join('|');
            })()
            "#,
        )
        .expect("CharacterData methods should parse WebIDL arguments");

    assert_eq!(
        result,
        "undefinedXdefnull|ndef|throw:IndexSizeError|throw:TypeError"
    );
}
#[test]
fn character_data_edit_methods_queue_noop_mutation_records() {
    let mut vm = new_storage_test_vm("https://character-data-noop-mutations.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const text = document.createTextNode('CHANGED');
              const observer = new MutationObserver(() => {});
              observer.observe(text, { characterData: true, characterDataOldValue: true });
              text.appendData('');
              text.insertData(2, '');
              text.deleteData(0, 0);
              text.replaceData(0, 2, 'CH');
              return observer.takeRecords().map(record => record.oldValue).join('|');
            })()
            "#,
        )
        .expect("CharacterData no-op edit methods should queue mutation records");

    assert_eq!(result, "CHANGED|CHANGED|CHANGED|CHANGED");
}
#[test]
fn character_data_methods_preserve_split_surrogate_pairs() {
    let mut vm = new_storage_test_vm("https://character-data-surrogates.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const codes = value => Array.from(
                { length: value.length },
                (_, index) => value.charCodeAt(index).toString(16)
              );
              const text = document.createTextNode('test');
              text.data = '🌠 test 🌠 TEST';
              const substring = codes(text.substringData(1, 8));
              text.replaceData(1, 4, '--');
              const replaced = codes(text.data);

              const comment = document.createComment('test');
              comment.data = '🌠 test 🌠 TEST';
              comment.insertData(1, '\uDF1F ');
              const inserted = codes(comment.data);
              comment.data = '🌠 test 🌠 TEST';
              comment.deleteData(1, 4);
              const deleted = codes(comment.data);

              return JSON.stringify({ substring, replaced, inserted, deleted });
            })()
            "#,
        )
        .expect("CharacterData methods should preserve split surrogate code units");

    assert_eq!(
        result,
        r#"{"substring":["df20","20","74","65","73","74","20","d83c"],"replaced":["d83c","2d","2d","73","74","20","d83c","df20","20","54","45","53","54"],"inserted":["d83c","df1f","20","df20","20","74","65","73","74","20","d83c","df20","20","54","45","53","54"],"deleted":["d83c","73","74","20","d83c","df20","20","54","45","53","54"]}"#
    );
}
#[test]
fn live_character_data_accessors_parse_webidl_values() {
    let mut vm = new_storage_test_vm("https://character-data-accessor-webidl.test/");

    let result = vm
        .eval(
            r##"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };
  const text = document.createTextNode('seed');
  const comment = document.createComment('note');
  text.data = {
    toString() {
      return 'data-object';
    }
  };
  const dataObject = `${text.data}:${text.nodeValue}`;
  text.data = null;
  const dataNull = `${text.data}:${text.nodeValue}`;
  const dataSymbol = probe(() => { text.data = Symbol('data'); });
  comment.nodeValue = {
    toString() {
      return 'node-object';
    }
  };
  const nodeObject = `${comment.data}:${comment.nodeValue}`;
  comment.nodeValue = null;
  const nodeNull = `${comment.data}:${comment.nodeValue}`;
  comment.nodeValue = undefined;
  const nodeUndefined = `${comment.data}:${comment.nodeValue}`;
  const nodeSymbol = probe(() => { comment.nodeValue = Symbol('nodeValue'); });
  return [
    dataObject,
    dataNull,
    dataSymbol,
    nodeObject,
    nodeNull,
    nodeUndefined,
    nodeSymbol
  ].join('|');
})()
"##,
        )
        .expect("live character-data accessors should parse WebIDL values");

    assert_eq!(
        result,
        "data-object:data-object|:|throw:TypeError|node-object:node-object|:|:|throw:TypeError"
    );
}
#[test]
fn text_control_selection_methods_parse_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://forms-selection-webidl.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'text';
              input.value = 'abcdef';
              function probe(callback) {
                try {
                  return String(callback());
                } catch (error) {
                  return 'throw:' + error.name;
                }
              }
              input.setSelectionRange(undefined, '3.9', null);
              const first = `${input.selectionStart},${input.selectionEnd},${input.selectionDirection}`;
              const missing = probe(() => input.setSelectionRange(1));
              const symbolDirection = probe(() => input.setSelectionRange(0, 1, Symbol()));
              const afterFailed = `${input.selectionStart},${input.selectionEnd},${input.selectionDirection}`;
              input.setSelectionRange(0, 1, 'backward');
              const backward = `${input.selectionStart},${input.selectionEnd},${input.selectionDirection}`;
              input.selectionDirection = 'forward';
              const forward = `${input.selectionStart},${input.selectionEnd},${input.selectionDirection}`;
              input.setSelectionRange(-1, 2);
              return [
                first,
                missing,
                symbolDirection,
                afterFailed,
                backward,
                forward,
                `${input.selectionStart},${input.selectionEnd},${input.selectionDirection}`
              ].join('|');
            })()
            "#,
        )
        .expect("text control selection methods should parse WebIDL arguments");

    assert_eq!(
        result,
        "0,3,none|throw:TypeError|throw:TypeError|0,3,none|0,1,backward|0,1,forward|2,2,none"
    );
}

#[test]
fn text_control_selection_accessors_use_owner_prototypes() {
    let mut vm = new_storage_test_vm("https://forms-selection-prototypes.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const assert = (condition, message) => {
                if (!condition) throw new Error(message);
              };
              const own = (object, name) =>
                Object.prototype.hasOwnProperty.call(object, name);
              const accessor = (prototype, name) => {
                const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
                assert(!!descriptor, `${name} descriptor missing`);
                assert(typeof descriptor.get === "function", `${name} getter`);
                assert(typeof descriptor.set === "function", `${name} setter`);
                assert(descriptor.enumerable === true, `${name} enumerable`);
                assert(descriptor.configurable === true, `${name} configurable`);
              };

              for (const prototype of [HTMLInputElement.prototype, HTMLTextAreaElement.prototype]) {
                accessor(prototype, "selectionStart");
                accessor(prototype, "selectionEnd");
                accessor(prototype, "selectionDirection");
              }

              const input = document.createElement("input");
              input.type = "text";
              input.value = "abcdef";
              const textarea = document.createElement("textarea");
              textarea.value = "ghijkl";
              const detachedDoc = document.implementation.createHTMLDocument("");
              const detachedInput = detachedDoc.createElement("input");
              detachedInput.type = "text";
              detachedInput.value = "mnop";
              const detachedTextarea = detachedDoc.createElement("textarea");
              detachedTextarea.value = "qrst";

              for (const element of [input, textarea, detachedInput, detachedTextarea]) {
                for (const name of ["selectionStart", "selectionEnd", "selectionDirection"]) {
                  assert(!own(element, name), `${element.localName}.${name} should not be own before set`);
                }
              }

              input.selectionStart = 1;
              input.selectionEnd = 3;
              input.selectionDirection = "backward";
              textarea.selectionStart = 2;
              textarea.selectionEnd = 4;
              detachedInput.selectionStart = 1;
              detachedInput.selectionEnd = 2;
              detachedTextarea.selectionStart = 1;
              detachedTextarea.selectionEnd = 3;

              for (const element of [input, textarea, detachedInput, detachedTextarea]) {
                for (const name of ["selectionStart", "selectionEnd", "selectionDirection"]) {
                  assert(!own(element, name), `${element.localName}.${name} should stay inherited`);
                  assert(delete element[name], `${element.localName}.${name} delete`);
                  assert(!own(element, name), `${element.localName}.${name} should not be own after delete`);
                }
              }

              return [
                input.selectionStart,
                input.selectionEnd,
                input.selectionDirection,
                textarea.selectionStart,
                textarea.selectionEnd,
                detachedInput.selectionStart,
                detachedInput.selectionEnd,
                detachedTextarea.selectionStart,
                detachedTextarea.selectionEnd
              ].join("|");
            })()
            "#,
        )
        .expect("text control selection prototype accessors should evaluate");

    assert_eq!(result, "1|3|backward|2|4|1|2|1|3");
}

#[test]
fn same_value_writes_retain_backward_selection_after_blur() {
    let mut vm = new_parsed_test_vm(
        "https://control-same-value-selection.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  for (const name of ['input', 'textarea']) {
    const control = document.body.appendChild(document.createElement(name));
    control.value = 'apple';
    const initialDirection = control.selectionDirection;
    control.setSelectionRange(2, 4, 'backward');
    control.focus();
    control.blur();
    const range = () => [control.selectionStart, control.selectionEnd, control.selectionDirection].join();
    control.value = 'apple';
    if (range() !== '2,4,backward') return name + ':same:' + range();
    control.value = 'app';
    if (range() !== '3,3,' + initialDirection) return name + ':short:' + range();
    control.focus();
    if (range() !== '3,3,' + initialDirection) return name + ':focus:' + range();
  }
  return 'ok';
})()
"#,
        )
        .expect("preserve cached backward selections on equivalent value writes");
    assert_eq!(result, "ok");
}

#[test]
fn text_control_foreign_value_setters_preserve_selection_on_failure() {
    let mut vm = new_parsed_test_vm(
        "https://text-control-foreign-value-setters-preserve.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                for (const [tag, type] of [["input", child.HTMLInputElement], ["textarea", child.HTMLTextAreaElement]]) {
                    const control = document.createElement(tag);
                    const set = Object.getOwnPropertyDescriptor(type.prototype, "value").set;
                    set.call(control, "a\r\nbc");
                    const expected = tag === "textarea" ? "a\nbc" : "abc";
                    control.setSelectionRange(1, 3, "backward");
                    const sentinel = {};
                    const failure = caught(() => set.call(control, {toString() { throw sentinel; }}));
                    check(failure === sentinel, "original exception");
                    check(caught(() => set.call(control, Symbol())) instanceof child.TypeError, "setter realm");
                    check(control.value === expected, tag + " value");
                    check(control.selectionStart === 1 && control.selectionEnd === 3 &&
                          control.selectionDirection === "backward", tag + " selection");
                }
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn text_control_value_setters_reset_selection_only_when_api_value_changes() {
    let mut vm = new_storage_test_vm("https://forms-selection-value-reset.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'text';
              input.value = 'hello';
              input.setSelectionRange(1, 3, 'backward');
              input.value = 'hello';
              const inputSame = [
                input.selectionStart,
                input.selectionEnd,
                input.selectionDirection
              ].join(':');
              input.value = 'hello2';
              const inputDifferent = [
                input.selectionStart,
                input.selectionEnd,
                input.selectionDirection
              ].join(':');

              const textarea = document.createElement('textarea');
              textarea.value = 'hell\no';
              textarea.setSelectionRange(1, 3, 'backward');
              textarea.value = 'hell\r\no';
              const textareaSame = [
                textarea.selectionStart,
                textarea.selectionEnd,
                textarea.selectionDirection
              ].join(':');
              textarea.value = 'hello2';
              const textareaDifferent = [
                textarea.selectionStart,
                textarea.selectionEnd,
                textarea.selectionDirection
              ].join(':');

              return [
                inputSame,
                inputDifferent,
                textareaSame,
                textareaDifferent
              ].join('|');
            })()
            "#,
        )
        .expect("text control value selection reset should evaluate");

    assert_eq!(result, "1:3:backward|6:6:none|1:3:backward|6:6:none");
}
#[cfg(feature = "devtools")]
#[test]
fn keyboard_edit_events_use_the_edited_documents_window_as_view() {
    let mut vm = new_parsed_test_vm(
        "https://keyboard-input-event-view.test/",
        "<!doctype html><body>",
    );
    vm.eval(
        r#"
        function startEditing(owner) {
          const doc = owner.document;
          const field = doc.body.appendChild(doc.createElement('input'));
          const events = [];
          field.focus();
          for (const type of ['beforeinput', 'input']) {
            field.addEventListener(type, event => {
              events.push(event.type + ':' + (event.view === owner));
              if (event.type === 'beforeinput' && event.data === 'y') event.preventDefault();
            });
          }
          window.editResult = () => [field.value, ...events].join(',');
        }
    "#,
    )
    .unwrap();
    for owner in [
        "window",
        "document.body.appendChild(document.createElement('iframe')).contentWindow",
    ] {
        vm.eval(&format!("startEditing({owner})")).unwrap();
        for (key, code) in [("x", "KeyX"), ("y", "KeyY")] {
            vm.dispatch_key_event("keydown", key, code, key, 0, false, true)
                .unwrap();
            vm.dispatch_key_event("keyup", key, code, "", 0, false, false)
                .unwrap();
        }
        assert_eq!(
            vm.eval("editResult()").unwrap(),
            "x,beforeinput:true,input:true,beforeinput:true",
            "{owner}"
        );
    }
}

#[test]
fn select_and_form_reset_use_utf16_offsets_in_text_controls() {
    let mut vm = new_parsed_test_vm(
        "https://control-selection.test/",
        "<!doctype html><form><input><textarea></textarea></form>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const form = document.querySelector("form");
          const controls = [...form.querySelectorAll("input,textarea")];
          for (const control of controls) {
            control.defaultValue = "a😀b";
            control.value = "😀😃";
            control.setSelectionRange(1, 2);
            control.select();
          }
          const snapshot = () => controls.map(control =>
            [control.value, control.selectionStart, control.selectionEnd].join(":")).join("|");
          const selected = snapshot();
          form.reset();
          return [selected, snapshot()].join("/");
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "😀😃:0:4|😀😃:0:4/a😀b:4:4|a😀b:4:4");
}

#[test]
fn range_value_resanitizes_ties_and_impossible_bounds() {
    let mut vm = new_parsed_test_vm(
        "https://range-step-bound-changes.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const range = document.createElement('input');
  range.type = 'range';
  range.min = '10';
  range.max = '30';
  range.step = '4';
  range.value = '20';
  const snapshot = () => [range.value, range.valueAsNumber, range.validity.stepMismatch].join();
  const values = [snapshot()];
  range.max = '18';
  values.push(snapshot());
  range.min = '23';
  values.push(snapshot());
  return values.join('|');
})()
"#,
        )
        .expect("resanitize range values on conflicting bound changes");
    assert_eq!(result, "22,22,false|18,18,false|23,23,false");
}

#[test]
fn focused_input_type_changes_restore_the_editor_without_refocusing() {
    let mut vm = new_storage_html_test_vm("https://input-selection-type.test/");
    let result = vm.eval(r#"
    (() => {
      const box = document.body.appendChild(document.createElement("div"));
      const selection = getSelection();
      for (const kind of ["text", "password", "remove", "invalid"]) {
        box.innerHTML = '<input type="button" value="xy" contenteditable>';
        const input = box.firstChild;
        const events = [];
        input.onfocus = input.oninput = e => events.push(e.inputType || e.type);
        input.focus();
        if (kind === "remove") input.removeAttribute("type");
        else input.type = kind;
        if (document.activeElement !== input || selection.anchorNode !== box || selection.anchorOffset !== 0 ||
            input.selectionStart !== 0 || input.selectionEnd !== 0 ||
            !document.queryCommandEnabled("insertText") || !document.execCommand("insertText", false, "abc") ||
            input.value !== "abcxy" || input.textContent !== "" || input.selectionStart !== 3 ||
            events.join() !== "focus,insertText") {
          return JSON.stringify([kind, input.value, input.textContent, events]);
        }
      }
      return "ok";
    })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn input_type_changes_preserve_unaffected_selections() {
    let mut vm = new_storage_html_test_vm("https://input-selection-retain.test/");
    let result = vm
        .eval(
            r#"
    (() => {
      document.body.innerHTML = '<input value="abcd"><input type="button">';
      const [input, other] = document.querySelectorAll("input");
      const selection = getSelection();
      input.focus();
      input.setSelectionRange(1, 3, "backward");
      const range = selection.getRangeAt(0);
      other.type = "text";
      input.type = "search";
      const retained = selection.getRangeAt(0) === range && input.selectionDirection === "backward"
        && document.execCommand("insertText", false, "X") && input.value === "aXd";
      selection.removeAllRanges();
      input.setAttribute("type", "SEARCH");
      const cleared = selection.rangeCount === 0 && !document.queryCommandEnabled("insertText");
      input.type = "button";
      input.type = "text";
      const restored = document.execCommand("insertText", false, "Y") && input.value === "YaXd";
      return JSON.stringify([retained, cleared, restored]);
    })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "[true,true,true]");
}

#[test]
fn text_control_default_value_type_and_reset_paths_clamp_selection() {
    let mut vm = new_storage_test_vm("https://forms-selection-clamp-reset.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const textarea = document.createElement('textarea');
              textarea.textContent = 'foobar';
              textarea.selectionStart = 3;
              textarea.selectionEnd = 5;
              textarea.firstChild.remove();
              const textareaAfterRemove = `${textarea.selectionStart}:${textarea.selectionEnd}`;
              textarea.appendChild(document.createTextNode('foobar'));
              textarea.selectionStart = 3;
              textarea.selectionEnd = 5;
              textarea.defaultValue = 'foobar';
              const textareaAfterDefault = `${textarea.selectionStart}:${textarea.selectionEnd}`;

              const urlInput = document.createElement('input');
              urlInput.type = 'text';
              urlInput.value = 'http://example.com   ';
              urlInput.type = 'url';
              const urlAfterType = `${urlInput.selectionStart}:${urlInput.selectionEnd}`;

              const colorInput = document.createElement('input');
              colorInput.type = 'text';
              colorInput.value = '#123456xx';
              colorInput.type = 'color';
              colorInput.type = 'text';
              const colorAfterType = `${colorInput.selectionStart}:${colorInput.selectionEnd}`;

              const checkboxFromNumber = document.createElement('input');
              checkboxFromNumber.type = 'number';
              checkboxFromNumber.value = 'bad';
              checkboxFromNumber.type = 'checkbox';
              const checkboxAfterType = checkboxFromNumber.value;

              const radioFromDate = document.createElement('input');
              radioFromDate.type = 'date';
              radioFromDate.value = 'not-a-date';
              radioFromDate.type = 'radio';
              const radioAfterType = radioFromDate.value;

              const hiddenToText = document.createElement('input');
              hiddenToText.type = 'hidden';
              hiddenToText.value = 'abcdefghij';
              hiddenToText.type = 'text';
              const hiddenToTextSelection = `${hiddenToText.selectionStart}:${hiddenToText.selectionEnd}`;

              const checkboxToSearch = document.createElement('input');
              checkboxToSearch.type = 'checkbox';
              checkboxToSearch.type = 'search';
              const checkboxToSearchSelection = `${checkboxToSearch.selectionStart}:${checkboxToSearch.selectionEnd}`;

              const form = document.createElement('form');
              const resetInput = document.createElement('input');
              resetInput.type = 'text';
              resetInput.setAttribute('value', 'abc');
              form.append(resetInput);
              resetInput.value = 'abcde';
              form.reset();
              const afterFormReset = `${resetInput.value}:${resetInput.selectionStart}:${resetInput.selectionEnd}`;

              return [
                textareaAfterRemove,
                textareaAfterDefault,
                urlAfterType,
                colorAfterType,
                checkboxAfterType,
                radioAfterType,
                hiddenToTextSelection,
                checkboxToSearchSelection,
                afterFormReset
              ].join('|');
            })()
            "#,
        )
        .expect("text control selection clamp/reset paths should evaluate");

    assert_eq!(result, "0:0|0:0|18:18|0:0|on|on|0:0|0:0|abc:3:3");
}

#[test]
fn input_click_activation_state_and_type_change_defaults_match_browser_order() {
    let mut vm = new_storage_html_test_vm("https://forms-input-click-activation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const results = [];

  const checkbox = document.createElement('input');
  checkbox.type = 'checkbox';
  host.appendChild(checkbox);
  const checkboxEvents = [];
  checkbox.addEventListener('click', event => {
    checkboxEvents.push(`click:${checkbox.checked}`);
    event.preventDefault();
    checkboxEvents.push(`prevented:${checkbox.checked}`);
  });
  checkbox.click();
  checkboxEvents.push(`after:${checkbox.checked}`);
  results.push(checkboxEvents.join(','));

  const dispatched = document.createElement('input');
  dispatched.type = 'checkbox';
  host.appendChild(dispatched);
  const dispatchedEvents = [];
  dispatched.addEventListener('click', () => dispatchedEvents.push(`click:${dispatched.checked}`));
  dispatched.addEventListener('input', () => dispatchedEvents.push('input'));
  dispatched.addEventListener('change', () => dispatchedEvents.push('change'));
  const allowed = dispatched.dispatchEvent(new MouseEvent('click', {
    bubbles: true,
    cancelable: true
  }));
  results.push(`${allowed}:${dispatched.checked}:${dispatchedEvents.join(',')}`);

  const form = document.createElement('form');
  const typeChanged = document.createElement('input');
  typeChanged.type = 'text';
  typeChanged.name = 'n1';
  typeChanged.value = 'v1';
  form.appendChild(typeChanged);
  host.appendChild(form);
  const submits = [];
  form.addEventListener('submit', event => {
    event.preventDefault();
    submits.push(`${typeChanged.type}:${typeChanged.value}`);
  });
  typeChanged.addEventListener('click', () => {
    typeChanged.type = 'submit';
    typeChanged.value = 'v2';
  });
  typeChanged.click();
  results.push(submits.join(','));

  const radioForm = document.createElement('form');
  radioForm.innerHTML = '<input id="radio1" type="radio" name="group" checked><input id="radio2" type="radio" name="group">';
  host.appendChild(radioForm);
  const radio1 = radioForm.querySelector('#radio1');
  const radio2 = radioForm.querySelector('#radio2');
  const radioEvents = [];
  radio2.addEventListener('click', event => {
    radioEvents.push(`${radio1.checked}:${radio2.checked}`);
    event.preventDefault();
  });
  radio2.click();
  radioEvents.push(`${radio1.checked}:${radio2.checked}`);
  results.push(radioEvents.join(','));

  const singleRadio = document.createElement('input');
  singleRadio.type = 'radio';
  host.appendChild(singleRadio);
  singleRadio.addEventListener('click', event => event.preventDefault());
  singleRadio.click();
  results.push(String(singleRadio.checked));

  return results.join('|');
})()
"#,
        )
        .expect("input click activation probe should evaluate");

    assert_eq!(
        result,
        "click:true,prevented:true,after:false|true:true:click:true,input,change|submit:v2|false:true,true:false|false"
    );
}

#[test]
fn checkbox_switch_reflects_presence_on_inputs_and_clones() {
    let mut vm = new_storage_html_test_vm("https://forms-input-switch.test/");
    let result = vm.eval(r#"
        (() => {
            for (const doc of [document, document.implementation.createHTMLDocument()]) {
                const input = doc.createElement('input');
                if (input.switch !== false || Object.hasOwn(input, 'switch')) return 'default';
                input.switch = 1;
                if (input.type !== 'text' || input.getAttribute('switch') !== '') return 'reflect';
                input.type = 'checkbox';
                const copy = input.cloneNode();
                input.switch = false;
                if (input.hasAttribute('switch') || !copy.switch || copy.type !== 'checkbox') return 'clone';
                copy.setAttribute('switch', 'false');
                if (!copy.switch) return 'presence';
                copy.removeAttribute('switch');
                if (copy.switch) return 'remove';
            }
            const changes = [];
            class SwitchInput extends HTMLInputElement {
                static get observedAttributes() { return ['switch']; }
                attributeChangedCallback(name, oldValue, value) { changes.push([oldValue, value]); }
            }
            customElements.define('switch-input', SwitchInput, {extends: 'input'});
            const input = document.createElement('input', {is: 'switch-input'});
            input.switch = true;
            input.switch = false;
            if (JSON.stringify(changes) !== '[[null,""],["",null]]') return 'reactions';
            return 'ok';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn checkbox_switch_preserves_indeterminateness_and_invalidates_styles() {
    let mut vm = new_parsed_test_vm(
        "https://forms-switch-selectors.test/",
        r#"<style>span {color:red} input:indeterminate + span {color:green}</style>
           <div><input type=checkbox checked><span></span></div>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
            const box = document.querySelector('input');
            const style = getComputedStyle(box.nextElementSibling);
            box.indeterminate = true;
            function check(mixed) {
                if (!box.indeterminate || !box.matches(':checked')) throw Error('lost input state');
                if (box.matches(':indeterminate') !== mixed) throw Error('indeterminate');
                if (box.parentNode.matches(':has(:indeterminate)') !== mixed) throw Error('parent');
                return style.color;
            }
            const colors = [check(true)];
            box.switch = true;
            colors.push(check(false));
            box.removeAttribute('switch');
            colors.push(check(true));
            return colors.join('|');
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "rgb(0, 128, 0)|rgb(255, 0, 0)|rgb(0, 128, 0)");
}

#[test]
fn checkbox_click_activation_tracks_trust_and_indeterminate_state() {
    let mut vm = new_storage_html_test_vm("https://forms-checkbox-click-activation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const results = [];

  for (const initiallyChecked of [false, true]) {
    const checkbox = document.createElement('input');
    checkbox.type = 'checkbox';
    checkbox.checked = initiallyChecked;
    checkbox.indeterminate = true;
    host.appendChild(checkbox);
    const events = [];
    checkbox.addEventListener('click', event => {
      events.push(`click:${event.isTrusted}:${checkbox.checked}:${checkbox.indeterminate}`);
    });
    checkbox.addEventListener('input', event => {
      events.push(`input:${event.isTrusted}:${checkbox.checked}:${checkbox.indeterminate}`);
    });
    checkbox.addEventListener('change', event => {
      events.push(`change:${event.isTrusted}:${checkbox.checked}:${checkbox.indeterminate}`);
    });
    checkbox.click();
    events.push(`after:${checkbox.checked}:${checkbox.indeterminate}`);
    results.push(events.join(','));
  }

  const canceled = document.createElement('input');
  canceled.type = 'checkbox';
  host.appendChild(canceled);
  const canceledEvents = [];
  canceled.addEventListener('click', event => {
    canceledEvents.push(`click:${canceled.checked}:${canceled.indeterminate}`);
    canceled.indeterminate = true;
    event.preventDefault();
    canceledEvents.push(`prevented:${canceled.checked}:${canceled.indeterminate}`);
  });
  canceled.click();
  canceledEvents.push(`after:${canceled.checked}:${canceled.indeterminate}`);
  results.push(canceledEvents.join(','));

  return results.join('|');
})()
"#,
        )
        .expect("checkbox activation trust and indeterminate probe should evaluate");

    assert_eq!(
        result,
        "click:false:true:false,input:true:true:false,change:true:true:false,after:true:false|click:false:false:false,input:true:false:false,change:true:false:false,after:false:false|click:true:false,prevented:true:true,after:false:false"
    );
}

#[test]
fn detached_checkbox_and_radio_activation_omits_input_and_change_events() {
    let mut vm = new_storage_test_vm("https://forms-detached-activation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const results = [];
  for (const type of ['checkbox', 'radio']) {
    for (const dispatch of ['click', 'dispatchEvent']) {
      const input = document.createElement('input');
      input.type = type;
      const events = [];
      input.addEventListener('input', () => events.push('input'));
      input.addEventListener('change', () => events.push('change'));
      if (dispatch === 'click') {
        input.click();
      } else {
        input.dispatchEvent(new MouseEvent('click'));
      }
      results.push(`${type}:${dispatch}:${input.checked}:${events.join(',')}`);
    }
  }
  return results.join('|');
})()
"#,
        )
        .expect("detached input activation probe should evaluate");

    assert_eq!(
        result,
        "checkbox:click:true:|checkbox:dispatchEvent:true:|radio:click:true:|radio:dispatchEvent:true:"
    );
}

#[test]
fn dispatched_mouse_click_selects_one_activation_target() {
    let mut vm = new_storage_test_vm("https://forms-dispatched-activation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const results = [];

  const wrongClass = document.createElement('input');
  wrongClass.type = 'checkbox';
  const spoofedMouseEvent = new Event('click');
  Object.setPrototypeOf(spoofedMouseEvent, MouseEvent.prototype);
  wrongClass.dispatchEvent(spoofedMouseEvent);
  results.push(`wrong:${wrongClass.checked}`);

  const branded = document.createElement('input');
  branded.type = 'checkbox';
  const mouseEventWithoutMousePrototype = new MouseEvent('click');
  Object.setPrototypeOf(mouseEventWithoutMousePrototype, Event.prototype);
  branded.dispatchEvent(mouseEventWithoutMousePrototype);
  results.push(`branded:${branded.checked}`);

  const parent = document.createElement('input');
  parent.type = 'checkbox';
  parent.append(new Text('target'));
  parent.firstChild.dispatchEvent(new MouseEvent('click', { bubbles: true }));
  results.push(`parent:${parent.checked}`);

  const nonBubblingParent = document.createElement('input');
  nonBubblingParent.type = 'checkbox';
  nonBubblingParent.append(new Text('target'));
  nonBubblingParent.firstChild.dispatchEvent(new MouseEvent('click'));
  results.push(`nonbubbling:${nonBubblingParent.checked}`);

  for (const type of ['checkbox', 'radio']) {
    const input = document.createElement('input');
    input.type = type;
    input.disabled = true;
    input.dispatchEvent(new MouseEvent('click'));
    results.push(`disabled-${type}:${input.checked}`);

    const canceled = document.createElement('input');
    canceled.type = type;
    canceled.disabled = true;
    let checkedDuringClick = false;
    canceled.onclick = event => {
      checkedDuringClick = canceled.checked;
      event.preventDefault();
    };
    canceled.dispatchEvent(new MouseEvent('click', { cancelable: true }));
    results.push(`canceled-${type}:${checkedDuringClick}:${canceled.checked}`);
  }

  return results.join('|');
})()
"#,
        )
        .expect("dispatched mouse click activation probe should evaluate");

    assert_eq!(
        result,
        "wrong:false|branded:true|parent:true|nonbubbling:false|disabled-checkbox:true|canceled-checkbox:true:false|disabled-radio:true|canceled-radio:true:false"
    );
}

#[tokio::test]
async fn text_control_selection_mutations_queue_select_event() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://forms-selection-select-event.test/",
        &loader,
    );
    macro_rules! advance_until_select_event_count {
        ($expected:expr, $context:literal) => {{
            for _ in 0..8 {
                if vm
                    .eval("globalThis.__textControlSelectEvents.length")
                    .expect("text control select event count should evaluate")
                    == $expected.to_string()
                {
                    break;
                }
                if !vm
                    .run_one_oldest_ready_page_task_executor_turn(&loader)
                    .await
                    .expect($context)
                {
                    break;
                }
            }
        }};
    }

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'text';
              input.value = 'foobar';
              globalThis.__textControlSelectInput = input;
              globalThis.__textControlSelectEvents = [];
              input.addEventListener('select', (event) => {
                globalThis.__textControlSelectEvents.push([
                  event.type,
                  event.isTrusted,
                  event.bubbles,
                  event.cancelable,
                  input.selectionStart,
                  input.selectionEnd
                ].join(':'));
              });

              input.setSelectionRange(0, input.value.length);
              return [
                globalThis.__textControlSelectEvents.length,
                input.selectionStart,
                input.selectionEnd
              ].join(':');
            })()
            "#,
        )
        .expect("selection mutation setup should evaluate");

    assert_eq!(result, "0:0:6");
    advance_until_select_event_count!(1, "wait driver should advance queued select event");
    assert_eq!(
        vm.eval("globalThis.__textControlSelectEvents.join('|')")
            .expect("queued select event log should evaluate"),
        "select:true:true:false:0:6"
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const input = globalThis.__textControlSelectInput;
              globalThis.__textControlSelectEvents = [];
              input.setRangeText('xy', 0, 3, 'select');
              return [
                globalThis.__textControlSelectEvents.length,
                input.value,
                input.selectionStart,
                input.selectionEnd
              ].join(':');
            })()
            "#,
        )
        .expect("setRangeText select-event setup should evaluate");

    assert_eq!(result, "0:xybar:0:2");
    advance_until_select_event_count!(
        1,
        "wait driver should advance queued setRangeText select event"
    );
    assert_eq!(
        vm.eval("globalThis.__textControlSelectEvents.join('|')")
            .expect("queued setRangeText select event log should evaluate"),
        "select:true:true:false:0:2"
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const input = globalThis.__textControlSelectInput;
              globalThis.__textControlSelectEvents = [];
              input.setSelectionRange(1, 3);
              input.setSelectionRange(2, 4);
              return [
                globalThis.__textControlSelectEvents.length,
                input.selectionStart,
                input.selectionEnd
              ].join(':');
            })()
            "#,
        )
        .expect("coalesced select-event setup should evaluate");

    assert_eq!(result, "0:2:4");
    advance_until_select_event_count!(1, "wait driver should advance coalesced select event");
    assert_eq!(
        vm.eval("globalThis.__textControlSelectEvents.join('|')")
            .expect("coalesced select event log should evaluate"),
        "select:true:true:false:2:4"
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const input = globalThis.__textControlSelectInput;
              globalThis.__textControlSelectEvents = [];
              input.selectionStart = 1;
              input.selectionDirection = 'backward';
              return [
                globalThis.__textControlSelectEvents.length,
                input.selectionStart,
                input.selectionEnd,
                input.selectionDirection
              ].join(':');
            })()
            "#,
        )
        .expect("selection accessor select-event setup should evaluate");

    assert_eq!(result, "0:1:4:backward");
    advance_until_select_event_count!(1, "wait driver should advance accessor select event");
    assert_eq!(
        vm.eval("globalThis.__textControlSelectEvents.join('|')")
            .expect("accessor select event log should evaluate"),
        "select:true:true:false:1:4"
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const input = globalThis.__textControlSelectInput;
              globalThis.__textControlSelectEvents = [];
              input.select();
              return [
                globalThis.__textControlSelectEvents.length,
                input.selectionStart,
                input.selectionEnd
              ].join(':');
            })()
            "#,
        )
        .expect("select() async select-event setup should evaluate");

    assert_eq!(result, "0:0:5");
    advance_until_select_event_count!(1, "wait driver should advance select() select event");
    assert_eq!(
        vm.eval("globalThis.__textControlSelectEvents.join('|')")
            .expect("select() select event log should evaluate"),
        "select:true:true:false:0:5"
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const input = globalThis.__textControlSelectInput;
              globalThis.__textControlSelectEvents = [];
              input.select();
              return [
                globalThis.__textControlSelectEvents.length,
                input.selectionStart,
                input.selectionEnd
              ].join(':');
            })()
            "#,
        )
        .expect("repeated select() async select-event setup should evaluate");

    assert_eq!(result, "0:0:5");
    let _ = vm
        .run_one_oldest_ready_page_task_executor_turn(&loader)
        .await
        .expect("wait driver should check repeated select() select event");
    assert_eq!(
        vm.eval("globalThis.__textControlSelectEvents.join('|')")
            .expect("repeated select() select event log should evaluate"),
        ""
    );
}
#[tokio::test]
async fn unchanged_background_text_control_selections_do_not_queue_change_events() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://forms-selection-unchanged-events.test/",
        &loader,
    );
    vm.eval(
        r#"
if (!document.documentElement) document.appendChild(document.createElement('html'));
if (!document.body) document.documentElement.appendChild(document.createElement('body'));
globalThis.controls = [];
for (const tag of ['input', 'textarea']) for (const connected of [true, false]) {
  const control = document.createElement(tag);
  if (connected) document.body.append(control);
  control.value = 'abcdef';
  control.setSelectionRange(0, 0);
  controls.push(control);
}
'ready'
"#,
    )
    .unwrap();
    for _ in 0..32 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .unwrap()
        {
            break;
        }
    }
    assert_eq!(
        vm.eval(
            r#"
globalThis.changes = [];
controls.forEach((control, index) => {
  control.addEventListener('selectionchange', () => changes.push(index));
  control.setSelectionRange(0, 0);
  control.selectionDirection = 'none';
  control.value = '';
  control.setRangeText('foo');
});
JSON.stringify(controls.map(c => [c.value, c.selectionStart, c.selectionEnd, c.selectionDirection]))
"#
        )
        .unwrap(),
        r#"[["foo",0,0,"none"],["foo",0,0,"none"],["foo",0,0,"none"],["foo",0,0,"none"]]"#
    );
    for _ in 0..32 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .unwrap()
        {
            break;
        }
    }
    assert_eq!(vm.eval("JSON.stringify(changes)").unwrap(), "[]");

    vm.eval("controls[0].focus(); controls[0].setSelectionRange(3, 3)")
        .unwrap();
    for _ in 0..32 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .unwrap()
        {
            break;
        }
    }
    // A focused editor's value replacement changes the live selection even
    // when the cached caret offset remains the same.
    vm.eval("changes.length = 0; controls[0].value = 'bar'")
        .unwrap();
    assert_eq!(vm.eval("JSON.stringify(changes)").unwrap(), "[]");
    for _ in 0..32 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .unwrap()
        {
            break;
        }
    }
    assert_eq!(vm.eval("JSON.stringify(changes)").unwrap(), "[0]");

    vm.eval(
        r#"
globalThis.untouched = document.createElement('input');
untouched.defaultValue = 'abc';
document.body.append(untouched);
untouched.focus();
"ready"
"#,
    )
    .unwrap();
    for _ in 0..32 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .unwrap()
        {
            break;
        }
    }
    // Marking the value dirty without changing its text is not a value change.
    vm.eval("changes.length = 0; untouched.addEventListener('selectionchange', () => changes.push('untouched')); untouched.setRangeText('')").unwrap();
    for _ in 0..32 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .unwrap()
        {
            break;
        }
    }
    assert_eq!(vm.eval("JSON.stringify(changes)").unwrap(), "[]");
}

#[tokio::test]
async fn text_control_clone_resets_selection_but_still_queues_select_event() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://forms-selection-clone.test/",
        &loader,
    );

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'text';
              input.value = 'foobar';
              input.setSelectionRange(2, 4, 'backward');

              const textarea = document.createElement('textarea');
              textarea.value = 'foobar';
              textarea.setSelectionRange(1, 5, 'forward');

              const inputClone = input.cloneNode(true);
              const textareaClone = textarea.cloneNode(true);
              globalThis.__textControlInputClone = inputClone;
              globalThis.__textControlTextareaClone = textareaClone;
              globalThis.__textControlCloneSelectEvents = [];
              globalThis.__textControlCloneSelectionEvents = [];
              inputClone.addEventListener('selectionchange', () => {
                globalThis.__textControlCloneSelectionEvents.push('input');
              });
              textareaClone.addEventListener('selectionchange', () => {
                globalThis.__textControlCloneSelectionEvents.push('textarea');
              });
              inputClone.addEventListener('select', (event) => {
                globalThis.__textControlCloneSelectEvents.push([
                  'input',
                  event.isTrusted,
                  event.bubbles,
                  event.cancelable,
                  inputClone.selectionStart,
                  inputClone.selectionEnd
                ].join(':'));
              });
              textareaClone.addEventListener('select', (event) => {
                globalThis.__textControlCloneSelectEvents.push([
                  'textarea',
                  event.isTrusted,
                  event.bubbles,
                  event.cancelable,
                  textareaClone.selectionStart,
                  textareaClone.selectionEnd
                ].join(':'));
              });

              const beforeInput = `${inputClone.selectionStart}:${inputClone.selectionEnd}`;
              const beforeTextarea = `${textareaClone.selectionStart}:${textareaClone.selectionEnd}`;
              inputClone.setSelectionRange(0, inputClone.value.length);
              textareaClone.selectionEnd = textareaClone.value.length;
              const afterInput = `${inputClone.selectionStart}:${inputClone.selectionEnd}`;
              const afterTextarea = `${textareaClone.selectionStart}:${textareaClone.selectionEnd}`;

              return [
                `${inputClone.value}:${beforeInput}:${afterInput}:${inputClone.selectionDirection}`,
                `${textareaClone.value}:${beforeTextarea}:${afterTextarea}:${textareaClone.selectionDirection}`,
                globalThis.__textControlCloneSelectEvents.length,
                globalThis.__textControlCloneSelectionEvents.join(',')
              ].join('|');
            })()
            "#,
        )
        .expect("text control clone setup should evaluate");

    assert_eq!(result, "foobar:0:0:0:6:none|foobar:0:0:0:6:none|0|");
    for _ in 0..8 {
        if vm
            .eval("globalThis.__textControlCloneSelectEvents.length")
            .expect("clone select event count should evaluate")
            == "2"
            && vm
                .eval("globalThis.__textControlCloneSelectionEvents.length")
                .expect("clone selectionchange event count should evaluate")
                == "2"
        {
            break;
        }
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should advance queued clone select events")
        {
            break;
        }
    }
    assert_eq!(
        vm.eval("globalThis.__textControlCloneSelectEvents.join('|')")
            .expect("queued clone select event log should evaluate"),
        "input:true:true:false:0:6|textarea:true:true:false:0:6"
    );
    assert_eq!(
        vm.eval("globalThis.__textControlCloneSelectionEvents.join('|')")
            .expect("queued clone selectionchange event log should evaluate"),
        "input|textarea"
    );
}
#[tokio::test]
async fn text_control_selectionchange_targets_document_for_shadow_controls() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://forms-selectionchange-shadow-text-control.test/",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.createElement('div');
  (document.body || document.documentElement || document).append(host);
  const shadow = host.attachShadow({ mode: 'open' });
  const input = document.createElement('input');
  shadow.append(input);
  input.value = 'hello';
  globalThis.__shadowTextControl = input;
  globalThis.__shadowTextControlInputEvents = [];
  globalThis.__shadowTextControlRootEvents = [];
  globalThis.__shadowTextControlDocumentEvents = [];
  input.addEventListener('selectionchange', event => {
    globalThis.__shadowTextControlInputEvents.push(
      [event.target === input, event.bubbles, event.cancelable, event.composed].join(',')
    );
  });
  shadow.addEventListener('selectionchange', event => {
    globalThis.__shadowTextControlRootEvents.push(event.target === input);
  });
  document.addEventListener('selectionchange', event => {
    globalThis.__shadowTextControlDocumentEvents.push(event.target === document ? 'document' : 'bubble');
  });
  input.focus();
  input.setSelectionRange(0, 1);
  return [
    input.selectionStart,
    input.selectionEnd,
    globalThis.__shadowTextControlInputEvents.length,
    globalThis.__shadowTextControlDocumentEvents.length
  ].join('|');
})()
"#,
        )
        .expect("shadow text control selectionchange setup should evaluate");

    assert_eq!(result, "0|1|0|0");
    for _ in 0..8 {
        if vm
            .eval("globalThis.__shadowTextControlDocumentEvents.length")
            .expect("document selectionchange event count should evaluate")
            == "1"
        {
            break;
        }
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should advance queued shadow selectionchange")
        {
            break;
        }
    }
    assert_eq!(
        vm.eval(
            "[__shadowTextControlInputEvents, __shadowTextControlRootEvents, __shadowTextControlDocumentEvents].join('|')",
        )
        .expect("shadow selectionchange event log should evaluate"),
        "||document"
    );

    let result = vm
        .eval(
            r#"
(() => {
  const input = globalThis.__shadowTextControl;
  globalThis.__shadowTextControlInputEvents = [];
  globalThis.__shadowTextControlRootEvents = [];
  globalThis.__shadowTextControlDocumentEvents = [];
  input.setSelectionRange(5, 5);
  return [input.selectionStart, input.selectionEnd].join('|');
})()
"#,
        )
        .expect("shadow text control caret setup should evaluate");
    assert_eq!(result, "5|5");
    for _ in 0..8 {
        if vm
            .eval("globalThis.__shadowTextControlDocumentEvents.length")
            .expect("document selectionchange pre-delete count should evaluate")
            == "1"
        {
            break;
        }
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should advance caret selectionchange")
        {
            break;
        }
    }
    assert_eq!(
        vm.eval(
            "[__shadowTextControlInputEvents, __shadowTextControlRootEvents, __shadowTextControlDocumentEvents].join('|')",
        )
        .expect("attached input caret selectionchange event log should evaluate"),
        "||document"
    );

    let result = vm
        .eval(
            r#"
(() => {
  const input = globalThis.__shadowTextControl;
  globalThis.__shadowTextControlInputEvents = [];
  globalThis.__shadowTextControlDocumentEvents = [];
  const returned = document.execCommand('delete');
  return [
    returned,
    input.value,
    input.selectionStart,
    input.selectionEnd,
    globalThis.__shadowTextControlInputEvents.length,
    globalThis.__shadowTextControlDocumentEvents.length
  ].join('|');
})()
"#,
        )
        .expect("shadow text control execCommand delete should evaluate");

    assert_eq!(result, "true|hell|4|4|0|0");
    for _ in 0..8 {
        if vm
            .eval("globalThis.__shadowTextControlDocumentEvents.length")
            .expect("document selectionchange delete count should evaluate")
            == "1"
        {
            break;
        }
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should advance document selectionchange")
        {
            break;
        }
    }
    assert_eq!(
        vm.eval(
            "globalThis.__shadowTextControlInputEvents.length + '|' + globalThis.__shadowTextControlDocumentEvents.join(',')",
        )
        .expect("document selectionchange delete log should evaluate"),
        "0|document"
    );
}

#[tokio::test]
async fn set_range_text_notifies_focused_controls_even_when_the_caret_stays_put() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for tag in ["input", "textarea"] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://set-range-text-selection.test/",
            &loader,
        );
        vm.eval(&format!("globalThis.tag = '{tag}'")).unwrap();
        vm.eval(
            r#"
            globalThis.control = document.createElement(tag);
            globalThis.background = document.createElement(tag);
            for (const el of [control, background]) {
              el.value = 'abc';
              (document.body || document.documentElement || document).append(el);
              el.setSelectionRange(3, 3);
            }
            control.focus();
            control.setSelectionRange(3, 3);
        "#,
        )
        .unwrap();
        for (script, expected) in [
            ("", ""),
            (
                r#"
                globalThis.log = [];
                for (const el of [control, background]) {
                  el.addEventListener('selectionchange', () => log.push(el === control ? 'active' : 'background'));
                  el.addEventListener('select', () => log.push('select'));
                  el.setRangeText('X', 0, 1, 'preserve');
                }
                if (log.length || control.value !== 'Xbc' ||
                    control.selectionStart !== 3 || control.selectionEnd !== 3) throw Error('replacement');
            "#,
                "active",
            ),
            (
                "log.length = 0; control.setRangeText('X', 0, 1, 'preserve');",
                "",
            ),
        ] {
            vm.eval(script).unwrap();
            for _ in 0..8 {
                if !vm
                    .run_one_oldest_ready_page_task_executor_turn(&loader)
                    .await
                    .unwrap()
                {
                    break;
                }
            }
            assert_eq!(
                vm.eval("(globalThis.log || []).join(',')").unwrap(),
                expected,
                "{tag} {script}"
            );
        }
    }
}

#[tokio::test]
async fn exec_delete_queues_a_bubbling_selectionchange_on_a_light_tree_control() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://forms-selectionchange-light-text-control.test/",
        &loader,
    );
    vm.eval(
        r#"
globalThis.control = document.createElement('input');
control.value = 'hello';
(document.body || document.documentElement || document).append(control);
control.focus();
control.setSelectionRange(5, 5);
"#,
    )
    .expect("focus and set the input caret");
    for _ in 0..8 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("drain selectionchange from caret setup")
        {
            break;
        }
    }

    let result = vm
        .eval(
            r#"
globalThis.deleteSelectionEvents = [];
for (const [name, node] of [['input', control], ['document', document]]) {
  node.addEventListener('selectionchange', event => {
    deleteSelectionEvents.push([name, event.target === control, event.bubbles].join(':'));
  });
}
const deleted = document.execCommand('delete');
[deleted, control.value, control.selectionStart, deleteSelectionEvents.length].join('|');
"#,
        )
        .expect("delete text and queue selectionchange");
    assert_eq!(result, "true|hell|4|0");
    for _ in 0..8 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("dispatch selectionchange after deletion")
        {
            break;
        }
    }
    assert_eq!(
        vm.eval("deleteSelectionEvents.join('|')")
            .expect("read selectionchange event targets"),
        "input:true:true|document:true:true"
    );
}

#[test]
fn text_control_edits_obey_only_the_html_readonly_attribute() {
    let mut vm = new_storage_html_test_vm(
        "https://text-control-edits-obey-only-the-html-readonly-attribute.test/",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          for (const tag of ["input", "textarea"]) {
            const field = document.createElement(tag);
            document.body.append(field);
            field.setAttributeNS("urn:other", "readonly", "");
            field.focus();
            let edits = 0;
            field.addEventListener("input", () => edits++);
            if (field.readOnly || !document.execCommand("insertText", false, "A") ||
                field.value !== "A" || edits !== 1) return false;
            field.setAttributeNS(null, "readonly", "");
            if (!field.readOnly || document.execCommand("insertText", false, "B") ||
                field.value !== "A" || edits !== 1) return false;
            field.removeAttributeNS(null, "readonly");
            if (!document.execCommand("insertText", false, "C") ||
                field.value !== "AC" || edits !== 2) return false;
          }
          return true;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn text_control_commands_recheck_the_editor_after_a_style_change() {
    let mut vm = new_parsed_test_vm(
        "https://hidden-editor.test/",
        "<!doctype html><div><input><textarea></textarea></div>",
    );
    vm.eval(
        r#"
        for (const field of document.querySelectorAll("input,textarea")) {
          const parent = field.parentElement;
          let edits = 0;
          field.addEventListener("input", () => edits++);
          for (const [target, style] of [
            [field, "display:none"], [parent, "display:none"],
            [field, "visibility:hidden"], [parent, "content-visibility:hidden"]
          ]) {
            field.value = "abc";
            field.focus();
            field.setSelectionRange(1, 2);
            target.style.cssText = style;
            for (const command of ["insertText", "insertHTML", "delete", "forwardDelete"]) {
              if (document.queryCommandEnabled(command) || document.execCommand(command, false, "x") ||
                  edits || field.value !== "abc" || field.selectionStart !== 1 || field.selectionEnd !== 2)
                throw new Error(field.localName + " " + command + " " + style);
            }
            field.setRangeText("y");
            if (field.value !== "ayc") throw new Error("Scripted replacement should still work");
            target.removeAttribute("style");
          }
          parent.style.display = "contents";
          field.style.opacity = "0";
          field.setSelectionRange(1, 2);
          if (!document.execCommand("insertText", false, "x") || field.value !== "axc" || edits !== 1)
            throw new Error("The control should be editable again");
          parent.removeAttribute("style");
        }
        "#,
    )
    .expect("editing commands require a rendered text control");
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_edit_stops_when_a_listener_hides_the_text_control() {
    let mut vm = new_parsed_test_vm(
        "https://hidden-editor.test/",
        "<!doctype html><div><input><textarea></textarea></div>",
    );
    vm.eval(
        r#"
        let field, calls;
        function prepare(tag, event) {
          field = document.querySelector(tag);
          field.parentElement.hidden = false;
          field.value = "abc";
          field.focus();
          field.setSelectionRange(1, 2);
          calls = [];
          field.addEventListener(event, () => {
            calls.push(event);
            field.parentElement.hidden = true;
          }, {once: true});
          field.oninput = () => calls.push("input");
        }
        "#,
    )
    .unwrap();
    for tag in ["input", "textarea"] {
        for event in ["keydown", "keypress", "beforeinput", "textInput"] {
            vm.eval(&format!("prepare('{tag}', '{event}')")).unwrap();
            vm.dispatch_key_event("keydown", "x", "KeyX", "x", 0, false, true)
                .unwrap();
            vm.dispatch_key_event("keyup", "x", "KeyX", "", 0, false, false)
                .unwrap();
            assert_eq!(
                vm.eval(
                    "[field.value, field.selectionStart, field.selectionEnd, ...calls].join('|')"
                )
                .unwrap(),
                format!("abc|1|2|{event}"),
                "{tag} hidden during {event}"
            );
        }
    }
}

#[test]
fn exec_command_insert_text_enforces_maxlength_in_utf16_units() {
    let mut vm = new_storage_test_vm("https://exec-command-insert-text-maxlength.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const input = document.createElement('input');
  input.setAttribute('maxlength', ' +10tail');
  body.append(input);
  const events = [];
  input.addEventListener('input', () => events.push('input'));
  input.focus();
  const returned = document.execCommand('insertText', false, '👨‍👩‍👧‍👦');

  const lineInput = document.createElement('input');
  body.append(lineInput);
  lineInput.focus();
  const lineReturned = document.execCommand('insertText', false, 'A\r\nB\n');

  const rangeInput = document.createElement('input');
  rangeInput.value = 'A😀B';
  body.append(rangeInput);
  rangeInput.setRangeText('x', 1, 3, 'end');

  return JSON.stringify({
    returned,
    value: input.value,
    valueLength: input.value.length,
    selectionStart: input.selectionStart,
    selectionEnd: input.selectionEnd,
    events,
    lineReturned,
    lineValue: lineInput.value,
    rangeValue: rangeInput.value,
    rangeSelection: [rangeInput.selectionStart, rangeInput.selectionEnd]
  });
})()
"#,
        )
        .expect("execCommand insertText maxlength probe should evaluate");

    assert_eq!(
        result,
        r#"{"returned":true,"value":"👨‍👩‍👧‍","valueLength":9,"selectionStart":9,"selectionEnd":9,"events":["input"],"lineReturned":true,"lineValue":"A B","rangeValue":"AxB","rangeSelection":[2,2]}"#
    );
}

#[test]
fn text_editing_commands_skip_picker_inputs() {
    let mut vm = new_storage_html_test_vm("https://text-editing-commands-skip-picker-inputs.test/");
    let result = vm.eval(r#"
        (() => {
          for (const type of ['range', 'file', 'color', 'date', 'month', 'week', 'time', 'datetime-local']) {
            const field = document.createElement('input');
            field.type = type;
            document.body.append(field);
            field.focus();
            const original = field.value;
            let events = 0;
            field.oninput = field.onbeforeinput = () => ++events;
            for (const command of ['insertText', 'delete', 'forwardDelete']) {
              if (document.queryCommandEnabled(command) || document.execCommand(command, false, '3')) return false;
            }
            if (events || field.value !== original) return false;
            field.remove();
          }
          for (const type of ['number', 'email', 'text']) {
            const field = document.createElement('input');
            field.type = type;
            document.body.append(field);
            field.focus();
            if (!document.execCommand('insertText', false, '3') || field.value !== '3') return false;
            field.remove();
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn native_edit_events_use_the_edited_documents_window_as_view() {
    let mut vm = new_storage_html_test_vm("https://input-event-view.test/");
    vm.eval(
        r#"
      (() => {
        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        for (const owner of [window, child]) {
          const doc = owner.document;
          const field = doc.body.appendChild(doc.createElement('input'));
          const events = [];
          field.focus();
          for (const type of ['beforeinput', 'input']) {
            field.addEventListener(type, event => {
              events.push(event.type + ':' + (event.view === owner));
            });
          }
          doc.execCommand('insertText', false, 'x');
          field.dispatchEvent(new owner.InputEvent('input', {view: null}));
          if (field.value !== 'x' || events.join() !== 'input:true,input:false')
            throw Error(field.value + '/' + events.join());
        }
      })()
    "#,
    )
    .unwrap();
}

#[test]
fn exec_command_delete_reports_direction_in_text_controls() {
    let mut vm = new_parsed_test_vm(
        "https://control-delete-events.test/",
        "<!doctype html><input><input type=password><textarea></textarea>",
    );
    let result = vm
        .eval(
            r#"
        [...document.querySelectorAll("input, textarea")].map(control => {
          const events = [];
          control.onbeforeinput = () => events.push("beforeinput");
          control.oninput = event => {
            if (!(event instanceof InputEvent) || event.target !== control ||
                !event.bubbles || !event.composed || event.cancelable ||
                event.data !== null || event.getTargetRanges().length)
              throw new Error("Unexpected input event");
            events.push([event.inputType, control.value, control.selectionStart,
                         control.selectionEnd].join("/"));
          };
          control.focus();
          control.value = "a😀bc";
          control.setSelectionRange(3, 3);
          document.execCommand("delete");
          control.setSelectionRange(1, 2, "backward");
          document.execCommand("forwardDelete");
          control.setSelectionRange(0, 0);
          document.execCommand("delete");
          control.setSelectionRange(2, 2);
          document.execCommand("forwardDelete");
          return events.join("|");
        }).join(",")
    "#,
        )
        .unwrap();
    let expected = "deleteContentBackward/abc/1/1|deleteContentForward/ac/1/1";
    assert_eq!(result, [expected; 3].join(","));
}

#[test]
fn exec_command_text_control_deletion_preserves_surrogate_pairs() {
    let mut vm = new_storage_test_vm("https://exec-command-surrogate-pairs.test/");

    for tag in ["input", "textarea"] {
        for (initial, command, start, end, value, caret) in [
            ("A😀B", "delete", 3, 3, "AB", 1),
            ("A😀B", "forwardDelete", 1, 1, "AB", 1),
            ("A😀B", "delete", 2, 2, "AB", 1),
            ("A😀B", "forwardDelete", 2, 2, "A😀", 3),
            ("A😀B", "delete", 0, 0, "A😀B", 0),
            ("A😀B", "forwardDelete", 4, 4, "A😀B", 4),
            ("A😀B", "delete", 1, 2, "AB", 1),
            ("A😀B", "forwardDelete", 1, 2, "AB", 1),
            ("A😀B", "delete", 2, 3, "AB", 1),
            ("A😀B", "forwardDelete", 2, 3, "A😀", 3),
            ("A😀B", "delete", 1, 3, "AB", 1),
            ("A😀B", "forwardDelete", 1, 3, "AB", 1),
            ("A😀B", "delete", 0, 2, "B", 0),
            ("A😀B", "forwardDelete", 0, 2, "B", 0),
            ("A😀B", "delete", 2, 4, "A😀", 3),
            ("A😀B", "forwardDelete", 2, 4, "A😀", 3),
            ("", "delete", 0, 0, "", 0),
            ("", "forwardDelete", 0, 0, "", 0),
            ("😀", "delete", 1, 1, "", 0),
            ("😀", "forwardDelete", 1, 1, "😀", 1),
            ("A😀", "delete", 2, 2, "A", 1),
            ("A😀", "forwardDelete", 2, 2, "A😀", 2),
            ("😀😀", "delete", 3, 3, "😀", 2),
            ("😀😀", "forwardDelete", 3, 3, "😀😀", 3),
        ] {
            let result = vm
                .eval(&format!(
                    r#"
(() => {{
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const control = document.createElement('{tag}');
  body.append(control);
  control.value = '{initial}';
  control.focus();
  control.setSelectionRange({start}, {end});
  const before = [control.selectionStart, control.selectionEnd];
  const returned = document.execCommand('{command}');
  const result = [...before, returned, control.value, control.selectionStart, control.selectionEnd];
  control.remove();
  return JSON.stringify(result);
}})()
"#
                ))
                .expect("execCommand deletion should evaluate");
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&result).unwrap(),
                serde_json::json!([start, end, true, value, caret, caret]),
                "{tag} {command} value={initial:?} with selection [{start}, {end}]"
            );
        }
    }
}

#[test]
fn exec_command_insert_html_enforces_maxlength_in_utf16_units() {
    let mut vm = new_storage_test_vm("https://exec-command-insert-html-maxlength.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const input = document.createElement('input');
  input.setAttribute('maxlength', ' +10tail');
  body.append(input);
  const events = [];
  input.addEventListener('beforeinput', () => events.push('beforeinput'));
  input.addEventListener('input', () => events.push('input'));

  const supported = document.queryCommandSupported('InsertHTML');
  const enabledBeforeFocus = document.queryCommandEnabled('InsertHTML');
  input.focus();
  const enabled = document.queryCommandEnabled('InsertHTML');
  const returned = document.execCommand('InsertHTML', false, '👨‍👩‍👧‍👦');

  const markupInput = document.createElement('input');
  body.append(markupInput);
  markupInput.focus();
  const markupReturned = document.execCommand(
    'InsertHTML',
    false,
    '<b>A</b><br>B<script>C</script>&amp;'
  );

  const rangeInput = document.createElement('input');
  rangeInput.value = 'A😀B';
  body.append(rangeInput);
  rangeInput.setRangeText('x', 1, 3, 'end');

  input.readOnly = true;
  input.focus();
  const enabledReadonly = document.queryCommandEnabled('InsertHTML');
  const readonlyReturned = document.execCommand('InsertHTML', false, 'x');

  return JSON.stringify({
    supported,
    enabledBeforeFocus,
    enabled,
    returned,
    value: input.value,
    valueLength: input.value.length,
    selectionStart: input.selectionStart,
    selectionEnd: input.selectionEnd,
    events,
    markupReturned,
    markupValue: markupInput.value,
    rangeValue: rangeInput.value,
    rangeSelection: [rangeInput.selectionStart, rangeInput.selectionEnd],
    enabledReadonly,
    readonlyReturned
  });
})()
"#,
        )
        .expect("execCommand InsertHTML maxlength probe should evaluate");

    assert_eq!(
        result,
        r#"{"supported":true,"enabledBeforeFocus":false,"enabled":true,"returned":true,"value":"👨‍👩‍👧‍","valueLength":9,"selectionStart":9,"selectionEnd":9,"events":["input"],"markupReturned":true,"markupValue":"A BC&","rangeValue":"AxB","rangeSelection":[2,2],"enabledReadonly":false,"readonlyReturned":false}"#
    );
}

#[test]
fn exec_command_insert_html_matches_chromium_text_control_matrix() {
    let mut vm = new_storage_test_vm("https://exec-command-insert-html-matrix.test/");
    let failures = vm
        .eval(include_str!(
            "../../../../tests/fixtures/exec-command-insert-html.js"
        ))
        .expect("InsertHTML text control matrix should evaluate");
    assert_eq!(
        failures, "[]",
        "InsertHTML compatibility failures: {failures}"
    );
}

#[test]
fn input_file_value_setter_rejects_non_empty_values() {
    let mut vm = new_storage_test_vm("https://forms-input-file-value.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'file';
              function probe(value) {
                try {
                  input.value = value;
                  return `ok:${input.value}:${input.getAttribute('value')}`;
                } catch (error) {
                  return `throw:${error.name}:${input.value}:${input.getAttribute('value')}`;
                }
              }
              const empty = probe('');
              const nullValue = probe(null);
              const stringValue = probe('foo');
              const numberValue = probe(10);
              const undefinedValue = probe(undefined);
              input.setAttribute('value', 'bar');
              const withAttribute = probe('');
              return [
                empty,
                nullValue,
                stringValue,
                numberValue,
                undefinedValue,
                withAttribute
              ].join('|');
            })()
            "#,
        )
        .expect("file input value setter should evaluate");

    assert_eq!(
        result,
        "ok::null|ok::null|throw:InvalidStateError::null|throw:InvalidStateError::null|throw:InvalidStateError::null|ok::bar"
    );
}

#[test]
fn input_type_change_tracks_default_values_and_preserves_focus() {
    let mut vm = new_storage_test_vm("https://forms-input-type-clean-value.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              if (!document.documentElement) {
                document.appendChild(document.createElement('html'));
              }
              if (!document.body) {
                document.documentElement.appendChild(document.createElement('body'));
              }
              function run(focus) {
                const input = document.createElement('input');
                input.type = 'color';
                document.body.appendChild(input);
                if (focus) {
                  input.focus();
                }
                const colorDefault = input.value;
                input.type = 'text';
                const cleanTextValue = input.value;
                input.type = 'color';
                input.value = '#ffffff';
                input.type = 'text';
                return [
                  colorDefault,
                  cleanTextValue,
                  input.value,
                  !focus || document.activeElement === input
                ].join(':');
              }
              return [run(false), run(true)].join('|');
            })()
            "#,
        )
        .expect("input type clean-value transition should evaluate");

    assert_eq!(result, "#000000::#ffffff:true|#000000::#ffffff:true");
}

#[test]
fn input_color_value_parses_css_colors_across_value_sources() {
    let mut vm = new_storage_test_vm("https://forms-input-color-css.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'color';
              const values = [
                '#fff',
                'crimson',
                'rgb(1,1,1,0.2)',
                'hsl(150deg 100 53.5)',
                'color(display-p3 .5 0 0)',
                'color(display-p3 1 0 0)',
                'ActiveBorder',
                'currentColor',
                'inherit'
              ].map(value => {
                input.value = value;
                return input.value;
              });

              const fromAttribute = document.createElement('input');
              fromAttribute.setAttribute('type', 'color');
              fromAttribute.setAttribute('value', 'bisque');

              const fromTypeChange = document.createElement('input');
              fromTypeChange.setAttribute('value', 'color(display-p3 .5 0 0)');
              fromTypeChange.type = 'color';

              return [
                values.join(','),
                fromAttribute.value,
                fromTypeChange.value
              ].join('|');
            })()
            "#,
        )
        .expect("CSS color input value sanitization should evaluate");

    assert_eq!(
        result,
        "#ffffff,#dc143c,#010101,#12ff88,#8c0000,#ff0000,#a9a9a9,#000000,#000000|#ffe4c4|#8c0000"
    );
}

#[test]
fn text_control_ranges_clamp_both_offsets_to_the_converted_value() {
    let mut vm = new_storage_html_test_vm("https://selection.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        for (const tag of ["input", "textarea"]) {
            const field = document.createElement(tag);
            field.value = "abc";
            field.setSelectionRange(2, { valueOf() {
                field.value = "x😀y";
                return 99;
            } }, "backward");
            if (field.selectionStart !== 2 || field.selectionEnd !== 4) return tag + " units";
            if (field.selectionDirection !== "backward") return tag + " direction";
            field.setSelectionRange(99, 1);
            if (field.selectionStart !== 1 || field.selectionEnd !== 1) return tag + " reversed";
            field.setSelectionRange(99, 100);
            if (field.selectionStart !== 4 || field.selectionEnd !== 4) return tag + " past end";
        }
        return "ok";
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn input_color_options_apply_to_parser_values_and_form_reset() {
    let mut vm = new_storage_test_vm("https://forms-input-color-options.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const form = document.createElement('form');
              form.innerHTML = '<input value="color(display-p3 .4 0 0 / .25)" colorspace="DISPLAY-P3" type="color" alpha>';
              const input = form.firstElementChild;
              const initial = input.value;

              input.value = 'color(display-p3 0 .4 0 / .75)';
              input.alpha = false;
              input.alpha = true;
              const dirty = input.value;

              form.reset();
              return [initial, dirty, input.value].join('|');
            })()
            "#,
        )
        .expect("color input options should apply during parsing and reset");

    assert_eq!(
        result,
        "color(display-p3 0.4 0 0 / 0.25)|color(display-p3 0 0.4 0)|color(display-p3 0.4 0 0 / 0.25)"
    );
}

#[test]
fn text_control_selection_accessors_parse_webidl_values() {
    let mut vm = new_storage_test_vm("https://forms-selection-accessor-webidl.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'text';
              input.value = 'abcdef';
              let startValueOfCalls = 0;
              let endValueOfCalls = 0;
              function probe(callback) {
                try {
                  return String(callback());
                } catch (error) {
                  return 'throw:' + error.name;
                }
              }
              input.setSelectionRange(1, 5);
              input.selectionStart = {
                valueOf() {
                  startValueOfCalls += 1;
                  return '3.9';
                }
              };
              const afterStartObject = `${input.selectionStart},${input.selectionEnd}:${startValueOfCalls}`;
              input.setSelectionRange(0, 5);
              input.selectionEnd = {
                valueOf() {
                  endValueOfCalls += 1;
                  return null;
                }
              };
              const afterEndObject = `${input.selectionStart},${input.selectionEnd}:${endValueOfCalls}`;
              input.setSelectionRange(1, 4);
              const startSymbol = probe(() => { input.selectionStart = Symbol('start'); });
              const afterStartSymbol = `${input.selectionStart},${input.selectionEnd}`;
              const endThrowing = probe(() => {
                input.selectionEnd = {
                  valueOf() {
                    throw new RangeError('end');
                  }
                };
              });
              const afterEndThrowing = `${input.selectionStart},${input.selectionEnd}`;
              input.selectionStart = -1;
              return [
                afterStartObject,
                afterEndObject,
                startSymbol,
                afterStartSymbol,
                endThrowing,
                afterEndThrowing,
                `${input.selectionStart},${input.selectionEnd}`
              ].join('|');
            })()
            "#,
        )
        .expect("text control selection accessors should parse WebIDL values");

    assert_eq!(
        result,
        "3,5:1|0,0:1|throw:TypeError|1,4|throw:RangeError|1,4|6,6"
    );
}
#[test]
fn input_step_methods_parse_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://forms-step-webidl.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'number';
              input.step = '2';
              input.value = '4';
              function probe(callback) {
                try {
                  return String(callback());
                } catch (error) {
                  return 'throw:' + error.name;
                }
              }
              input.stepUp(undefined);
              const afterDefault = input.value;
              input.stepDown('1.9');
              const afterString = input.value;
              input.stepUp(4294967297);
              const afterWrap = input.value;
              const symbol = probe(() => input.stepUp(Symbol()));
              const afterSymbol = input.value;
              input.stepDown(null);
              return [
                afterDefault,
                afterString,
                afterWrap,
                symbol,
                afterSymbol,
                input.value
              ].join('|');
            })()
            "#,
        )
        .expect("input step methods should parse WebIDL arguments");

    assert_eq!(result, "6|4|6|throw:TypeError|6|6");
}
#[test]
fn input_numeric_setters_parse_webidl_values() {
    let mut vm = new_storage_test_vm("https://forms-numeric-setters-webidl.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const input = document.createElement('input');
              input.type = 'number';
              const textarea = document.createElement('textarea');
              let valueAsNumberCalls = 0;
              let maxLengthCalls = 0;
              let sizeCalls = 0;
              function probe(callback) {
                try {
                  return String(callback());
                } catch (error) {
                  return 'throw:' + error.name;
                }
              }
              input.valueAsNumber = {
                valueOf() {
                  valueAsNumberCalls += 1;
                  return '7.5';
                }
              };
              const valueObject = `${input.value}:${valueAsNumberCalls}`;
              input.valueAsNumber = NaN;
              const valueNaN = `${input.value}:${Number.isNaN(input.valueAsNumber)}`;
              const valueInfinity = probe(() => { input.valueAsNumber = Infinity; });
              const valueSymbol = probe(() => { input.valueAsNumber = Symbol('n'); });
              const valueThrowing = probe(() => {
                input.valueAsNumber = {
                  valueOf() {
                    throw new RangeError('valueAsNumber');
                  }
                };
              });
              const checkbox = document.createElement('input');
              checkbox.type = 'checkbox';
              const unsupportedFinite = probe(() => { checkbox.valueAsNumber = 1; });
              const unsupportedInfinity = probe(() => { checkbox.valueAsNumber = Infinity; });
              const unsupportedSymbol = probe(() => { checkbox.valueAsNumber = Symbol('n'); });
              input.maxLength = {
                valueOf() {
                  maxLengthCalls += 1;
                  return '4.9';
                }
              };
              const maxObject = `${input.maxLength}:${maxLengthCalls}`;
              const maxSymbol = probe(() => { input.maxLength = Symbol('max'); });
              const maxNegative = probe(() => { input.maxLength = -1; });
              textarea.minLength = null;
              const minNull = textarea.minLength;
              input.size = {
                valueOf() {
                  sizeCalls += 1;
                  return '8.9';
                }
              };
              const sizeObject = `${input.size}:${sizeCalls}`;
              const sizeZero = probe(() => { input.size = 0; });
              input.size = -1;
              const sizeNegative = input.size;
              const sizeSymbol = probe(() => { input.size = Symbol('size'); });
              return [
                valueObject,
                valueNaN,
                valueInfinity,
                valueSymbol,
                valueThrowing,
                unsupportedFinite,
                unsupportedInfinity,
                unsupportedSymbol,
                maxObject,
                maxSymbol,
                maxNegative,
                minNull,
                sizeObject,
                sizeZero,
                sizeNegative,
                sizeSymbol
              ].join('|');
            })()
            "#,
        )
        .expect("input numeric setters should parse WebIDL values");

    assert_eq!(
        result,
        "7.5:1|:true|throw:TypeError|throw:TypeError|throw:RangeError|throw:InvalidStateError|throw:TypeError|throw:TypeError|4:1|throw:TypeError|throw:IndexSizeError|0|8:1|throw:IndexSizeError|20|throw:TypeError"
    );
}

#[test]
fn value_as_date_converts_nullable_dates_before_type_checks() {
    let mut vm = new_storage_html_test_vm("https://date-input-nullable-date.test/");
    let result = vm.eval(r##"
        (() => {
            const input = document.createElement('input');
            for (const type of ['text', 'date', 'month', 'week', 'time']) {
              input.type = type;
              for (const invalid of [{}, Object.create(Date.prototype), 0, '']) {
                const before = input.value;
                try { input.valueAsDate = invalid; return type; }
                catch (e) { if (!(e instanceof TypeError) || input.value !== before) return type + e.name; }
              }
              for (const empty of [undefined, null, new Date(NaN)]) {
                if (type === 'text') {
                  try { input.valueAsDate = empty; return 'supported'; }
                  catch (e) { if (e.name !== 'InvalidStateError') return e.name; }
                } else {
                  input.valueAsDate = new Date(0);
                  if (!input.value) return 'valid date';
                  input.valueAsDate = empty;
                  if (input.value || input.valueAsDate !== null) return 'clear ' + type;
                }
              }
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn input_value_as_date_matches_supported_temporal_types() {
    let mut vm = new_storage_test_vm("https://forms-value-as-date.test/");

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
              function summarize(type, value, dateValue) {
                const input = document.createElement('input');
                input.type = type;
                input.value = value;
                const millis = input.valueAsDate && input.valueAsDate.getTime();
                input.valueAsDate = new Date(dateValue);
                const afterSet = input.value;
                input.valueAsDate = null;
                return `${type}:${millis}:${afterSet}:${input.value}`;
              }
              const hidden = document.createElement('input');
              hidden.type = 'hidden';
              const date = document.createElement('input');
              date.type = 'date';
              const datetime = document.createElement('input');
              datetime.type = 'datetime-local';
              datetime.value = '2026-01-01T00:00';
              return [
                summarize('date', '2019-12-10', '2016-02-29T00:00:00.000Z'),
                summarize('month', '2019-12', '2016-02-29T00:00:00.000Z'),
                summarize('week', '2019-W50', '2019-12-09T00:00:00.000Z'),
                summarize('time', '12:00', '1970-01-01T23:59:00.000Z'),
                `hidden:${hidden.valueAsDate}:${probe(() => { hidden.valueAsDate = new Date(0); })}`,
                `bad:${probe(() => { date.valueAsDate = {}; })}`,
                `invalid:${probe(() => { date.valueAsDate = new Date(NaN); })}:${date.value}`,
                `datetime:${datetime.valueAsDate}:${probe(() => { datetime.valueAsDate = new Date('2026-01-01T00:00:00.000Z'); })}`
              ].join('|');
            })()
            "#,
        )
        .expect("input valueAsDate should match temporal input semantics");

    assert_eq!(
        result,
        "date:1575936000000:2016-02-29:|month:1575158400000:2016-02:|week:1575849600000:2019-W50:|time:43200000:23:59:|hidden:null:throw:InvalidStateError|bad:throw:TypeError|invalid:undefined:|datetime:null:throw:InvalidStateError"
    );
}
#[test]
fn input_value_as_number_matches_temporal_and_range_types() {
    let mut vm = new_storage_test_vm("https://forms-value-as-number.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              function summarize(type, value, nextNumber) {
                const input = document.createElement('input');
                input.type = type;
                if (type === 'range') {
                  input.min = '0';
                  input.max = '100';
                }
                input.value = value;
                const before = input.valueAsNumber;
                input.valueAsNumber = nextNumber;
                return `${type}:${before}:${input.value}`;
              }
              return [
                summarize('date', '2019-12-10', 1456704000000),
                summarize('month', '2019-12', -1),
                summarize('week', '2019-W50', -20217600000),
                summarize('time', '12:00', 2.7343337071894478e26),
                summarize('time', '23:59', -3600000),
                summarize('datetime-local', '2019-12-10T12:00', 2.7343337071894478e26),
                summarize('number', '123.456', 1000),
                summarize('range', '', 50)
              ].join('|');
            })()
            "#,
        )
        .expect("input valueAsNumber should match HTML input numeric semantics");

    assert_eq!(
        result,
        "date:1575936000000:2016-02-29|month:599:1969-12|week:1575849600000:1969-W20|time:43200000:10:54:10.944|time:86340000:23:00|datetime-local:1575979200000:|number:123.456:1000|range:50:50"
    );
}
#[test]
fn select_collection_methods_parse_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://forms-select-webidl.test/");

    let result = vm
        .eval(
            r#"
            (() => {
              const select = document.createElement('select');
              select.innerHTML = `
                <option id="first" name="first-name" value="a">A</option>
                <option id="second" name="second-name" value="b">B</option>
                <option id="null" name="null-name" value="c">C</option>
                <option id="third" value="d">D</option>
              `;
              const options = select.options;
              function probe(callback) {
                try {
                  const value = callback();
                  return value && value.value ? value.value : String(value);
                } catch (error) {
                  return 'throw:' + error.name;
                }
              }
              const itemString = probe(() => select.item('1.9'));
              const itemWrapped = probe(() => select.item(-1));
              const namedNull = probe(() => select.namedItem(null));
              const namedSymbol = probe(() => select.namedItem(Symbol()));
              const itemMissing = probe(() => select.item());
              const namedMissing = probe(() => select.namedItem());
              select.remove('1.9');
              const afterSelectRemove = Array.from(options).map(option => option.value).join('');
              options.remove(Infinity);
              const afterOptionsInfinity = Array.from(options).map(option => option.value).join('');
              options.remove({ valueOf() { return 1; } });
              const afterOptionsObject = Array.from(options).map(option => option.value).join('');
              const optionsBigInt = probe(() => options.remove(1n));
              const selectBigInt = probe(() => select.remove(1n));
              return [
                itemString,
                itemWrapped,
                namedNull,
                namedSymbol,
                itemMissing,
                namedMissing,
                afterSelectRemove,
                afterOptionsInfinity,
                afterOptionsObject,
                optionsBigInt,
                selectBigInt
              ].join('|');
            })()
            "#,
        )
        .expect("select collection methods should parse WebIDL arguments");

    assert_eq!(
        result,
        "b|null|c|throw:TypeError|throw:TypeError|throw:TypeError|acd|cd|c|throw:TypeError|throw:TypeError"
    );
}
#[test]
fn select_remove_overload_preserves_webidl_argument_presence() {
    let mut vm = new_storage_test_vm("https://forms-select-remove-overload.test/");

    let result = vm
        .eval(
            r##"
(() => {
  const parent = document.body || document.documentElement || document;
  const values = select => Array.from(select.options).map(option => option.value).join('');
  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };

  const byUndefined = document.createElement('select');
  byUndefined.innerHTML = '<option value="a">A</option><option value="b">B</option>';
  byUndefined.remove(undefined);

  const byNull = document.createElement('select');
  byNull.innerHTML = '<option value="x">X</option><option value="y">Y</option>';
  byNull.remove(null);

  const byOmitted = document.createElement('select');
  byOmitted.innerHTML = '<option value="m">M</option>';
  parent.appendChild(byOmitted);
  const omittedResult = probe(() => byOmitted.remove());

  const bySymbol = document.createElement('select');
  bySymbol.innerHTML = '<option value="q">Q</option>';
  const symbolResult = probe(() => bySymbol.remove(Symbol('index')));

  return [
    values(byUndefined),
    values(byNull),
    omittedResult,
    String(byOmitted.parentNode === null),
    symbolResult,
    values(bySymbol)
  ].join('|');
})()
"##,
        )
        .expect("select.remove overload WebIDL probe should run");

    assert_eq!(result, "b|y|undefined|true|throw:TypeError|q");
}
#[test]
fn select_add_and_collection_setters_parse_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://forms-select-add-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = (callback) => {
    try {
      return String(callback());
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };

  const select = document.createElement('select');
  select.innerHTML = '<option value="a">A</option><option value="b">B</option><option value="c">C</option>';
  const options = select.options;
  const values = [];
  values.push(probe(() => select.add()));
  values.push(probe(() => options.add()));
  values.push(probe(() => select.add(document.createElement('div'))));
  values.push(probe(() => options.add(document.createElement('div'))));
  values.push(probe(() => select.add(new Option('symbol', 'symbol'), Symbol('before'))));
  values.push(probe(() => options.add(new Option('throw', 'throw'), { valueOf() { throw new RangeError('boom'); } })));

  options.add(new Option('middle', 'middle'), '1.9');
  select.add(new Option('front', 'front'), { valueOf() { return 0; } });
  select.add(new Option('end', 'end'), null);
  values.push(Array.from(options).map(option => option.value).join(','));

  const sized = document.createElement('select');
  sized.innerHTML = '<option value="x">X</option><option value="y">Y</option><option value="z">Z</option>';
  sized.length = '1.9';
  values.push(Array.from(sized.options).map(option => option.value).join(','));
  values.push(probe(() => { sized.length = Symbol('length'); }));
  sized.options.length = { valueOf() { return 3; } };
  values.push(String(sized.options.length));
  sized.length = -1;
  values.push(String(sized.length));
  sized.options.length = -1;
  values.push(String(sized.options.length));
  sized.options.length = 100001;
  values.push(String(sized.options.length));
  sized.options.selectedIndex = { valueOf() { return 2; } };
  values.push(String(sized.selectedIndex));
  values.push(probe(() => { sized.options.selectedIndex = Symbol('selectedIndex'); }));
  values.push(String(sized.selectedIndex));

  const indexed = document.createElement('select');
  indexed.options[10001] = new Option('large', 'large');
  values.push(String(indexed.options.length));
  values.push(indexed.options[10001].value);
  indexed.options[10001] = new Option('replace', 'replace');
  values.push(String(indexed.options.length));
  values.push(indexed.options[10001].value);

  return values.join('|');
})()
"#,
        )
        .expect("select add and collection setters should parse WebIDL arguments");

    assert_eq!(
        result,
        "throw:TypeError|throw:TypeError|throw:TypeError|throw:TypeError|throw:TypeError|throw:RangeError|front,a,middle,b,c,end|x|throw:TypeError|3|3|3|3|2|throw:TypeError|2|10002|large|10002|replace"
    );
}

#[test]
fn selected_index_setters_update_selectedcontent_and_run_clone_reactions() {
    let mut vm = new_parsed_test_vm(
        "https://select-selectedcontent-index.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const connected = [];
  customElements.define('x-selection-probe', class extends HTMLElement {
    connectedCallback() { connected.push(this); }
  });
  const results = [];
  for (const useCollection of [false, true]) {
    const select = document.createElement('select');
    select.innerHTML = `<button><selectedcontent></selectedcontent></button>
      <option>first</option><option><x-selection-probe>second</x-selection-probe></option>`;
    document.body.append(select);
    const source = select.options[1].firstElementChild;
    const content = select.querySelector('selectedcontent');
    const target = useCollection ? select.options : select;
    connected.length = 0;
    target.selectedIndex = 1;
    const clone = content.firstElementChild;
    const updated = clone !== source && clone?.textContent === 'second';
    const reacted = connected.length === 1 && connected[0] === clone;
    target.selectedIndex = -1;
    results.push({updated, reacted, cleared: content.childNodes.length === 0,
      noSelection: select.selectedIndex === -1 && select.options.selectedIndex === -1});
    select.remove();
  }
  return JSON.stringify(results);
})()
"#,
        )
        .expect("selectedIndex should update selectedcontent in the current reaction scope");
    assert_eq!(
        result,
        r#"[{"updated":true,"reacted":true,"cleared":true,"noSelection":true},{"updated":true,"reacted":true,"cleared":true,"noSelection":true}]"#,
    );
}

#[test]
fn select_setters_only_make_the_matching_option_dirty() {
    let mut vm = new_parsed_test_vm(
        "https://select-option-dirtiness.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const setters = [
    (select, matches) => { select.selectedIndex = matches ? 1 : -1; },
    (select, matches) => { select.options.selectedIndex = matches ? 1 : -1; },
    (select, matches) => { select.value = matches ? 'second' : 'missing'; },
  ];
  const results = [];
  for (const setSelection of setters) {
    const select = document.createElement('select');
    select.multiple = true;
    select.innerHTML = '<option>first</option><option>second</option>';
    const [first, second] = select.options;
    setSelection(select, true);
    setSelection(select, false);
    first.defaultSelected = true;
    second.defaultSelected = true;
    results.push([first.selected, second.selected]);
  }
  return JSON.stringify(results);
})()
"#,
        )
        .expect("only the selected option should ignore changes to its selected attribute");
    assert_eq!(result, "[[true,false],[true,false],[true,false]]");
}

#[test]
fn options_selected_index_uses_the_list_after_numeric_conversion() {
    let mut vm = new_parsed_test_vm(
        "https://options-index-reentrant-removal.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const select = document.createElement('select');
  select.innerHTML = '<option>a</option><option>b</option><option>c</option>';
  const options = select.options;
  const chosen = select.selectedOptions;
  const last = options[2];
  let conversions = 0;
  options.selectedIndex = {valueOf() {
    ++conversions;
    select.firstElementChild.remove();
    return 1;
  }};
  const before = [conversions, options.selectedIndex, select.selectedIndex,
                  select.value, chosen.length, chosen[0] === last];
  options.selectedIndex = 8;
  return [...before, select.selectedIndex, options.selectedIndex, chosen.length].join('|');
})()
"#,
        )
        .expect("resolve the live option index after valueOf removes an option");
    assert_eq!(result, "1|1|1|c|1|true|-1|-1|0");
}

#[test]
fn select_options_length_uses_the_select_owner_document() {
    let mut vm = new_storage_test_vm("https://select-options-owner.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const first = document.implementation.createHTMLDocument('');
  const second = document.implementation.createHTMLDocument('');
  const select = first.createElement('select');
  select.options.length = 1;
  const before = select.options[0].ownerDocument === first;
  second.adoptNode(select);
  select.options.length = 3;
  return before && [...select.options].every(option => option.ownerDocument === second);
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn boolean_form_properties_ignore_foreign_attributes_before_and_after_insertion() {
    let mut vm = new_storage_html_test_vm(
        "https://boolean-form-properties-ignore-foreign-attributes-before-and-after-insertion.test/",
    );
    let result = vm.eval(r#"
        (() => {
          const foreign = "urn:foreign";
          for (const [tag, properties] of [
            ["input", ["disabled", "readOnly", "required", "multiple", "formNoValidate"]],
            ["button", ["disabled", "formNoValidate"]], ["fieldset", ["disabled"]]
          ]) {
            const control = document.createElement(tag);
            for (const property of properties) control.setAttributeNS(foreign, property.toLowerCase(), "keep");
            for (const attached of [false, true]) {
              if (attached) document.body.append(control);
              for (const property of properties) {
                const attr = property.toLowerCase();
                if (control[property] !== false) throw Error(tag + "." + property);
                control[property] = true;
                if (!control[property] || !control.hasAttributeNS(null, attr)) return false;
                control[property] = false;
                if (control[property] || control.hasAttributeNS(null, attr) ||
                    control.getAttributeNS(foreign, attr) !== "keep") return false;
              }
            }
          }
          return true;
        })()
    "#).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn automatic_option_deselection_preserves_only_existing_dirty_flags() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const select = document.createElement('select');
        select.size = 3;
        const dirty = new Option('dirty');
        const clean = document.createElement('option');
        dirty.selected = true;
        select.append(dirty, clean);
        document.body.append(select);
        clean.defaultSelected = true;
        if (dirty.selected || !clean.selected) return 'peer';
        dirty.defaultSelected = true;
        if (dirty.selected || !clean.selected) return 'dirty';
        const incoming = new Option('new', 'value', true, true);
        select.append(incoming);
        if (clean.selected || !incoming.selected) return 'insert';
        clean.defaultSelected = false;
        clean.defaultSelected = true;
        if (!clean.selected || incoming.selected) return 'clean';
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn input_value_setter_reflects_both_default_modes_without_dirtying_the_control() {
    let mut vm = new_storage_html_test_vm("https://input-value-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  for (const type of ['hidden', 'submit', 'image', 'reset', 'button', 'checkbox', 'radio']) {
    const input = document.createElement('input');
    input.type = type;
    const observer = new MutationObserver(() => {});
    observer.observe(input, {attributes: true, attributeOldValue: true});
    input.value = 'first';
    if (input.getAttribute('value') !== 'first' || input.defaultValue !== 'first')
      return type + ' reflection';
    const records = observer.takeRecords();
    if (records.length !== 1 || records[0].attributeName !== 'value' || records[0].oldValue !== null)
      return type + ' mutation';
    input.setAttribute('value', 'second');
    if (input.value !== 'second') return type + ' stale value';
    input.removeAttribute('value');
    const fallback = type === 'checkbox' || type === 'radio' ? 'on' : '';
    if (input.value !== fallback) return type + ' missing attribute';
    observer.disconnect();

    const edited = document.createElement('input');
    edited.value = 'old text';
    edited.type = type;
    edited.value = 'new value';
    if (edited.value !== 'new value' || edited.defaultValue !== 'new value')
      return type + ' dirty replacement';
    edited.defaultValue = 'new default';
    if (edited.value !== 'new default') return type + ' dirty reflection';
    edited.removeAttribute('value');
    if (edited.value !== fallback) return type + ' dirty fallback';
  }
  const text = document.createElement('input');
  text.value = 'edited';
  text.defaultValue = 'default';
  return text.value === 'edited' && text.getAttribute('value') === 'default' ? 'ok' : 'text';
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn select_and_set_selection_range_keep_utf16_indices() {
    let mut vm = new_parsed_test_vm("https://forms.test/", "<!doctype html><body><input>");
    let result = vm
        .eval(
            r#"
(() => {
  const input = document.querySelector('input');
  input.value = 'a🍐b';
  input.select();
  const all = [input.selectionStart, input.selectionEnd];
  input.setSelectionRange(1, 3, 'backward');
  const part = [input.selectionStart, input.selectionEnd, input.selectionDirection];
  input.setSelectionRange(20, 50);
  return [all, part, [input.selectionStart, input.selectionEnd]].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "0,4|1,3,backward|4,4");
}

#[test]
fn select_value_chooses_only_the_first_of_duplicate_option_values() {
    let mut vm = new_parsed_test_vm(
        "https://forms.test/",
        r#"<!doctype html><body><select multiple><option value="🍐">a</option><option value="🍐" selected>b</option></select>"#,
    );
    let result = vm.eval(
        r#"
(() => {
  const select = document.querySelector('select');
  const [first, second] = select.options;
  select.value = '🍐';
  const chosen = [select.selectedIndex, first.selected, second.selected, select.selectedOptions.length];
  select.value = 'absent';
  return [...chosen, select.selectedIndex, select.selectedOptions.length].join('|');
})()
"#,
    ).unwrap();
    assert_eq!(result, "0|true|false|1|-1|0");
}

#[test]
fn select_and_options_share_selected_index_and_live_selected_options() {
    let mut vm = new_parsed_test_vm(
        "https://forms.test/",
        "<!doctype html><body><select><option>a</option><option>b</option></select>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const select = document.querySelector('select');
  const options = select.options;
  const selected = select.selectedOptions;
  options.selectedIndex = 1;
  const states = [select.value, selected[0] === options[1]];
  select.selectedIndex = -1;
  states.push(options.selectedIndex, selected.length);
  select.selectedIndex = 0;
  return [...states, selected[0] === options[0], selected.length].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "b|true|-1|0|true|1");
}

#[test]
fn text_input_type_change_keeps_the_focused_range() {
    let mut vm = new_parsed_test_vm(
        "https://forms.test/",
        r#"<!doctype html><body><input value="abcde">"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const input = document.querySelector('input');
  input.focus();
  input.setSelectionRange(1, 4, 'backward');
  input.type = 'search';
  const states = [document.activeElement === input, input.selectionStart,
                  input.selectionEnd, input.selectionDirection];
  input.type = 'number';
  return [...states, input.selectionStart === null].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|1|4|backward|true");
}

#[test]
fn selection_conversion_that_blurs_a_control_preserves_the_new_focus() {
    let mut vm = new_parsed_test_vm(
        "https://forms.test/",
        r#"<!doctype html><body><input value="abcde"><button>next</button>"#,
    );
    let result = vm.eval(
        r#"
(() => {
  const input = document.querySelector('input');
  const button = document.querySelector('button');
  input.focus();
  input.setSelectionRange(1, 2);
  getSelection().removeAllRanges();
  let calls = 0;
  input.selectionEnd = {valueOf() { calls++; button.focus(); return 4; }};
  return [document.activeElement === button, getSelection().rangeCount, input.selectionEnd, calls].join('|');
})()
"#,
    ).unwrap();
    assert_eq!(result, "true|0|4|1");
}

#[cfg(feature = "devtools")]
#[test]
fn email_editor_preserves_whitespace_but_submits_sanitized_addresses() {
    let mut vm = new_parsed_test_vm(
        "https://email-editor.test/",
        "<!doctype html><form><input type=email name=address></form>",
    );
    vm.eval(
        r#"
        window.field = document.querySelector('input');
        window.values = () => {
            field.select();
            return JSON.stringify([getSelection().toString(), field.value,
                new FormData(field.form).get('address'), field.validity.valid]);
        };
        field.focus();
        "#,
    )
    .unwrap();
    assert!(vm.insert_text_into_active_control(" foo@bar   ").unwrap());
    assert_eq!(
        vm.eval("field.defaultValue='old'; values()").unwrap(),
        r#"[" foo@bar   ","foo@bar","foo@bar",true]"#
    );
    assert_eq!(
        vm.eval("field.value=field.value; values()").unwrap(),
        r#"["foo@bar","foo@bar","foo@bar",true]"#
    );
    vm.eval("field.multiple=true;field.value=''").unwrap();
    assert!(vm.insert_text_into_active_control(" a@b , c@d ").unwrap());
    assert_eq!(
        vm.eval("values()").unwrap(),
        r#"[" a@b , c@d ","a@b,c@d","a@b,c@d",true]"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn email_editor_keeps_a_trailing_space_when_the_next_character_arrives() {
    let mut vm = new_parsed_test_vm(
        "https://email-editor.test/",
        "<!doctype html><input type=email>",
    );
    vm.eval("window.field=document.querySelector('input'); field.focus()")
        .unwrap();
    for text in ["a@b", " ", "c"] {
        assert!(vm.insert_text_into_active_control(text).unwrap());
    }
    assert_eq!(
        vm.eval(
            "JSON.stringify([field.value,field.validity.typeMismatch,field.validity.badInput])"
        )
        .unwrap(),
        r#"["a@b c",true,false]"#
    );
    vm.eval("field.select()").unwrap();
    assert!(vm.insert_text_into_active_control("  ").unwrap());
    assert_eq!(
        vm.eval("JSON.stringify([field.value,field.validity.valid,field.validity.badInput])")
            .unwrap(),
        r#"["",true,false]"#
    );
}
