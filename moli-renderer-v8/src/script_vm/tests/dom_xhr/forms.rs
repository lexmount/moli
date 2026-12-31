use super::*;

mod blob_download;
mod dialog;
mod event_activation;
mod named_lookup;
mod range_group;
mod select_state_styles;
mod wrappers;

#[test]
fn required_select_uses_the_first_empty_option_outside_an_optgroup() {
    let mut vm = new_storage_html_test_vm("https://wrapped-select-placeholder.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const select = document.createElement("select");
  select.required = true;
  select.innerHTML = '<div><option value="" selected>Choose</option><option>Ready</option></div>';
  document.body.append(select);
  const [placeholder, ready] = select.options;
  const wrapper = placeholder.parentElement;
  const wrappedPlaceholderMissing = select.validity.valueMissing;
  ready.selected = true;
  const readyValid = select.checkValidity();
  placeholder.selected = true;
  const group = document.createElement("optgroup");
  select.prepend(group);
  group.append(wrapper);
  const groupedEmptyValid = select.checkValidity();
  select.prepend(wrapper);
  select.multiple = true;
  placeholder.selected = true;
  const multipleDefaultValid = select.checkValidity();
  select.size = 1;
  const multipleSizeOneMissing = select.validity.valueMissing;
  return [wrappedPlaceholderMissing, readyValid, groupedEmptyValid,
          multipleDefaultValid, multipleSizeOneMissing].join("|");
})()
"#,
        )
        .expect("wrapped select placeholder validity should evaluate");
    assert_eq!(result, "true|true|true|true|true");
}

#[test]
fn datalist_options_follow_the_html_namespace_in_live_and_detached_documents() {
    let mut vm = new_parsed_test_vm("https://datalist-options.test/", "<!doctype html>");
    let result = vm
        .eval(
            r#"
[document, document.implementation.createHTMLDocument("")].map(owner => {
  const datalist = owner.createElement("datalist");
  owner.body.append(datalist);
  const html = owner.createElement("option");
  html.id = "html";
  const foreign = owner.createElementNS("urn:test", "option");
  foreign.id = "foreign";
  const prefixed = owner.createElementNS("http://www.w3.org/1999/xhtml", "p:option");
  prefixed.id = "prefixed";
  const wrapper = owner.createElement("div");
  wrapper.append(prefixed);
  datalist.append(html, foreign, wrapper);

  const options = datalist.options;
  const ids = () => Array.from(options, option => option.id).join(",");
  const before = ids();
  html.remove();
  return [before, ids(), options === datalist.options].join("|");
}).join(";")
"#,
        )
        .expect("datalist options should evaluate in both documents");
    assert_eq!(
        result,
        "html,prefixed|prefixed|true;html,prefixed|prefixed|true"
    );
}

#[test]
fn range_decimal_steps_round_from_the_minimum_without_binary_drift() {
    let mut vm = new_parsed_test_vm(
        "https://range-decimal-step-base.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const input = document.createElement('input');
  input.type = 'range';
  input.min = '0.1';
  input.max = '0.9';
  input.step = '0.2';
  input.value = '0.4';
  const read = () => input.value + ':' + input.validity.stepMismatch;
  const up = [read()];
  input.stepUp();
  up.push(read());
  input.stepDown(3);
  up.push(read());
  return up.join('|');
})()
"#,
        )
        .expect("step fractional range controls from a nonzero minimum");
    assert_eq!(result, "0.5:false|0.7:false|0.1:false");
}

#[test]
fn range_overflow_uses_the_same_effective_maximum_as_sanitization() {
    let mut vm = new_parsed_test_vm(
        "https://range-overflow-effective-max.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const input = document.body.appendChild(document.createElement('input'));
  input.type = 'range';
  input.min = '10';
  input.max = '5';
  const read = () => [
    input.value, input.validity.rangeOverflow, input.checkValidity(),
    input.matches(':in-range'), input.matches(':out-of-range'),
  ].join();
  const results = [read()];
  input.removeAttribute('min');
  input.max = '-2';
  results.push(read());
  input.type = 'number';
  input.value = '0';
  results.push(read());
  return results.join('|');
})()
"#,
        )
        .expect("use the effective range maximum for overflow checks");
    assert_eq!(
        result,
        "10,false,true,true,false|0,false,true,true,false|0,true,false,false,true"
    );
}

#[test]
fn selectedcontent_has_its_own_html_interface_in_each_realm() {
    let mut vm = new_parsed_test_vm(
        "https://selectedcontent-interface.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  document.body.innerHTML = '<select><button><selectedcontent></selectedcontent></button>' +
                            '<option>A</option><option>B</option></select><iframe></iframe>';
  const child = document.querySelector('iframe').contentWindow;
  const parsed = document.querySelector('selectedcontent');
  if (parsed.textContent !== 'A') return 'selected option';
  document.querySelector('select').selectedIndex = 1;
  if (parsed.textContent !== 'B') return 'new selection';
  if (HTMLSelectedContentElement === child.HTMLSelectedContentElement) return 'shared constructor';
  for (const win of [window, child]) {
    const doc = win.document;
    const C = win.HTMLSelectedContentElement;
    if (Object.getPrototypeOf(C) !== win.HTMLElement ||
        Object.getPrototypeOf(C.prototype) !== win.HTMLElement.prototype) return 'inheritance';
    const el = win === window ? parsed : doc.createElement('selectedcontent');
    for (const content of [el, el.cloneNode(true), doc.createElement('SELECTEDCONTENT'),
                            doc.implementation.createHTMLDocument().createElement('selectedcontent')]) {
      if (Object.getPrototypeOf(content) !== C.prototype) return 'prototype';
    }
    if (doc.createElementNS('urn:other', 'selectedcontent') instanceof C) return 'namespace';
    try { new C(); return 'direct construction'; }
    catch (e) { if (!(e instanceof win.TypeError)) throw e; }
  }
  class SelectionLabel extends HTMLSelectedContentElement {}
  customElements.define('selection-label', SelectionLabel, {extends: 'selectedcontent'});
  const label = new SelectionLabel();
  return label.localName === 'selectedcontent' && label instanceof SelectionLabel ? 'ok' : 'extends';
})()
"#,
        )
        .expect("selectedcontent HTML interface should be available to custom elements");
    assert_eq!(result, "ok");
}

#[test]
fn selectedcontent_captures_option_children_at_parser_stack_removal() {
    let mut vm = new_parsed_test_vm("https://selectedcontent-parser.test/", "<!doctype html>");
    let result = vm
        .eval(
            r#"
(() => {
  document.open();
  document.write('<select><button><selectedcontent></selectedcontent></button>' +
    '<em><option>entry<div>content</em>next</option></select>');
  document.close();
  const select = document.querySelector('select');
  return [select.value, select.options[0].innerHTML,
          select.querySelector('selectedcontent').innerHTML].join('|');
})()
"#,
        )
        .expect("the parser should finish an option removed during formatting repair");
    assert_eq!(result, "entry|entry|entry<div>content</div>");
}

#[test]
fn multiselect_selectedcontent_waits_for_the_parser_and_keeps_option_clones() {
    let mut vm = new_parsed_test_vm(
        "https://multiselect-selectedcontent.test/",
        "<!doctype html>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  document.open();
  document.write('<select multiple><button><selectedcontent>fallback</selectedcontent></button>' +
    '<option selected value="one"><b>one</b></option>');
  const content = document.querySelector('selectedcontent');
  const beforeClose = content.textContent;
  document.write('<option value="two">two</option>');
  document.close();
  const select = document.querySelector('select');
  const [one, two] = select.options;
  const [first, second] = content.children;
  const initial = [content.innerHTML, first.selected, second.selected, first !== one];
  two.setAttribute('selected', '');
  const selectedByAttribute = second.selected;
  one.selected = false;
  const selectedByProperty = first.selected;
  select.value = 'one';
  return JSON.stringify([beforeClose, ...initial, selectedByAttribute, selectedByProperty,
    first.selected, second.selected, first === content.firstElementChild, select.options.length]);
})()
"#,
        )
        .expect(
            "multiselect selectedcontent should evaluate after parser EOF and selection changes",
        );
    assert_eq!(
        result,
        r#"["fallback","<option selected=\"\" value=\"one\"><b>one</b></option><option value=\"two\">two</option>",true,false,true,true,false,true,false,true,2]"#
    );
}

#[test]
fn multiselect_parser_replaces_selectedcontent_once_at_end_tag_or_eof() {
    let mut vm = new_parsed_test_vm("https://multiselect-cloning.test/", "<!doctype html>");
    let result = vm
        .eval(
            r#"
(() => {
  const updates = [];
  for (const endTag of ['</select>', '']) {
    document.open();
    document.write('<select multiple><button><selectedcontent>fallback</selectedcontent>' +
                   '<selectedcontent></selectedcontent></button>');
    const [first, second] = document.querySelectorAll('selectedcontent');
    const fallback = first.firstChild;
    const observer = new MutationObserver(() => {});
    for (const content of [first, second]) observer.observe(content, {childList: true});
    document.write('<option>one</option><option selected>two</option>');
    if (observer.takeRecords().length) return 'cloned while parsing';
    if (endTag) document.write(endTag);
    document.close();
    const records = observer.takeRecords();
    observer.disconnect();
    if (records.length !== 2) return 'record count: ' + records.length;
    if (records[0].removedNodes[0] !== fallback) return 'lost fallback';
    for (const [i, record] of records.entries()) {
      const target = [first, second][i];
      if (record.target !== target || record.addedNodes[0] !== target.firstChild)
        return 'unexpected replacement';
      updates.push([record.removedNodes.length, record.addedNodes.length, target.textContent]);
    }
  }
  return JSON.stringify(updates);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"[[1,2,"onetwo"],[0,2,"onetwo"],[1,2,"onetwo"],[0,2,"onetwo"]]"#
    );
}

#[test]
fn writing_option_selected_resynchronizes_all_multiselect_clones() {
    let mut vm = new_parsed_test_vm(
        "https://multiselect-clone-selectedness.test/",
        "<!doctype html>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const select = document.createElement('select');
  select.multiple = true;
  select.innerHTML = '<button><selectedcontent></selectedcontent><selectedcontent></selectedcontent></button>' +
    '<option selected>one</option><option>two</option>';
  document.body.append(select);
  const [one, two] = select.options;
  const contents = [...select.querySelectorAll('selectedcontent')];
  const clones = contents.map(content => [...content.children]);
  const selectedness = () => clones.map(options => options.map(option => option.selected));

  const initial = selectedness();
  clones[0][0].selected = false;
  clones[1][1].selected = true;
  one.selected = true;
  const afterSameValue = selectedness();

  clones[1][0].selected = false;
  two.selected = true;
  const afterChangedValue = selectedness();
  const preservedClones = contents.every((content, index) =>
    content.children.length === clones[index].length &&
    clones[index].every((option, childIndex) => content.children[childIndex] === option));

  return JSON.stringify([initial, afterSameValue, afterChangedValue, preservedClones]);
})()
"#,
        )
        .expect("option.selected writes should synchronize every existing multiselect clone");
    assert_eq!(
        result,
        "[[[true,false],[true,false]],[[true,false],[true,false]],[[true,true],[true,true]],true]"
    );
}

#[test]
fn multiselect_selectedcontent_rebuilds_after_unselected_options_move() {
    let mut vm = new_parsed_test_vm("https://multiselect-option-move.test/", "<!doctype html>");
    vm.eval(
        r#"
const select = document.createElement('select');
select.innerHTML = '<button><selectedcontent></selectedcontent></button>' +
  '<option selected>one</option><option>two</option>';
document.body.append(select);
select.multiple = true;
const content = select.querySelector('selectedcontent');
const [one, two] = select.options;
const snapshot = () => [...content.children].map(option => option.textContent).join(',');
const before = snapshot();
select.moveBefore(two, one);
const reorderedSynchronously = snapshot();
queueMicrotask(() => {
  const reordered = snapshot();
  two.remove();
  const removedSynchronously = snapshot();
  queueMicrotask(() => {
    const removed = snapshot();
    select.multiple = false;
    globalThis.optionMoveTrace = [before, reorderedSynchronously, reordered,
      removedSynchronously, removed, content.innerHTML].join('|');
  });
});
"#,
    )
    .expect("multiselect option moves should schedule a refresh");
    let result = vm
        .eval("globalThis.optionMoveTrace")
        .expect("multiselect option move trace should evaluate");
    assert_eq!(result, "one,two|one,two|two,one|two,one|one|one");
}

#[test]
fn form_data_recomputes_the_first_legend_exception_after_reordering() {
    let mut vm = new_parsed_test_vm(
        "https://formdata-first-legend-reorder.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const form = document.createElement('form');
  form.innerHTML = '<fieldset disabled><legend><input name=first value=a></legend>' +
    '<input name=body value=b><legend><input name=second value=c></legend></fieldset>';
  const fieldset = form.firstChild;
  const read = () => [...new FormData(form)].map(entry => entry.join('=')).join();
  const results = [read()];
  fieldset.insertBefore(fieldset.lastChild, fieldset.firstChild);
  results.push(read());
  fieldset.disabled = false;
  results.push(read());
  return results.join('|');
})()
"#,
        )
        .expect("follow the first legend when serializing a disabled fieldset");
    assert_eq!(result, "first=a|second=c|second=c,first=a,body=b");
}

#[test]
fn changing_the_first_legend_refreshes_styles_in_the_other_legend() {
    let mut vm = new_parsed_test_vm(
        "https://legend-style.test/",
        r#"<!doctype html><style>
        input:enabled + span { --state: enabled }
        input:disabled + span { --state: disabled }
        </style><body>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const group = document.createElement('fieldset');
  group.disabled = true;
  group.innerHTML = '<legend><input><span></span></legend>'.repeat(2);
  document.body.append(group);
  const [first, second] = group.children;
  const states = [];
  function record() {
    for (const legend of [first, second])
      states.push(getComputedStyle(legend.lastElementChild).getPropertyValue('--state').trim());
  }
  record();
  const empty = document.createElement('legend');
  group.prepend(empty);
  record();
  empty.remove();
  record();
  group.moveBefore(second, first);
  record();
  group.remove();
  return states.join('|');
})()
"#,
        )
        .expect("both legends should reflect the updated exemption");
    assert_eq!(
        result,
        "enabled|disabled|disabled|disabled|enabled|disabled|disabled|enabled",
    );
}

#[test]
fn disabled_fieldset_clicks_follow_the_first_legend_after_reordering() {
    let mut vm = new_storage_html_test_vm("https://disabled-fieldset-legend.test/");
    let result = vm.eval(r##"
        (() => {
            const f = document.createElement('fieldset');
            f.innerHTML = '<legend><button id=a></button></legend><legend><button id=b></button></legend><button id=c></button>';
            document.body.appendChild(f);
            f.disabled=true;
            let calls=[];
            f.addEventListener('click', e=>calls.push(e.target.id));
            const [a,b,c]=f.querySelectorAll('button');
            a.click(); b.click(); c.click();
            f.prepend(b.parentNode);
            a.click(); b.click(); c.click();
            c.dispatchEvent(new MouseEvent('click',{bubbles:true}));
            f.remove();
            return calls.join()==='a,b,c' ? 'ok' : calls.join();
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn multiselect_selectedcontent_updates_after_reconnecting_inserted_options() {
    let mut vm = new_parsed_test_vm("https://multiselect-reconnect.test/", "<!doctype html>");
    vm.eval(
        r#"
const select = document.createElement('select');
select.multiple = true;
select.innerHTML = '<button><selectedcontent></selectedcontent></button>' +
  '<option selected>one</option>';
document.body.append(select);
const content = select.querySelector('selectedcontent');
const original = content.firstElementChild;
select.remove();
select.append(new Option('two'));
queueMicrotask(() => {
  const detached = [content.textContent, content.firstElementChild === original];
  document.body.append(select);
  globalThis.reconnectTrace = JSON.stringify([detached, [...content.children].map(c => c.text)]);
});
"#,
    )
    .expect("multiselect option insertion should complete");
    assert_eq!(
        vm.eval("globalThis.reconnectTrace").unwrap(),
        r#"[["one",true],["one","two"]]"#,
    );
}

#[test]
fn selectedcontent_clones_upgrade_in_the_selection_reaction_scope() {
    let mut vm = new_parsed_test_vm("https://selectedcontent-reactions.test/", "<!doctype html>");
    let result = vm
        .eval(
            r#"
(() => {
  const select = document.createElement('select');
  const log = [];
  let reenter = false;
  customElements.define('option-reaction', class extends HTMLElement {
    constructor() {
      super();
      if (this.parentElement?.localName === 'selectedcontent') {
        log.push('construct ' + this.textContent);
      }
    }
    connectedCallback() {
      this.isClone = this.parentElement?.localName === 'selectedcontent';
      if (!this.isClone) return;
      log.push('connect ' + this.textContent);
      if (reenter && this.textContent === 'B') {
        select.selectedIndex = 0;
        log.push('inner returned');
      }
    }
    disconnectedCallback() {
      if (this.isClone) log.push('disconnect ' + this.textContent);
    }
  });
  select.innerHTML = '<button><selectedcontent></selectedcontent></button>' +
    '<option><option-reaction>A</option-reaction></option>' +
    '<option><option-reaction>B</option-reaction></option>';
  document.body.append(select);
  log.length = 0;
  reenter = true;
  select.selectedIndex = 1;
  log.push('outer returned');
  log.push(select.querySelector('selectedcontent').textContent);
  return log.join('|');
})()
"#,
        )
        .expect("selection changes should invoke clone reactions");
    assert_eq!(
        result,
        "construct B|connect B|construct A|connect A|disconnect B|inner returned|disconnect A|outer returned|A"
    );
}

#[test]
fn selectedcontent_preserves_the_registry_of_clones_after_omitted_siblings() {
    let mut vm = new_storage_html_test_vm("https://selectedcontent-registry.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const registry = new CustomElementRegistry();
  class ScopedOptionContent extends HTMLElement {}
  registry.define("scoped-option-content", ScopedOptionContent);

  const select = document.createElement("select");
  select.innerHTML = "<button><selectedcontent></selectedcontent></button>";
  const option = select.appendChild(document.createElement("option"));
  const wrapper = option.appendChild(document.createElement("div"));
  wrapper.append(
    document.createElement("object", {customElementRegistry: null}),
    document.createElement("scoped-option-content", {customElementRegistry: registry})
  );
  document.body.append(select);
  select.selectedIndex = 0;

  const copy = select.querySelector("selectedcontent > div");
  return [copy.children.length, copy.firstChild instanceof ScopedOptionContent].join("|");
})()
"#,
        )
        .expect("selectedcontent clone registry should evaluate");
    assert_eq!(result, "1|true");
}

#[test]
fn form_submission_target_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-form-submission-target-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["form", "target", "target", "foreign-frame", "preview", "", "preview"], ["input", "formtarget", "formTarget", "foreign-frame", "preview", "", "preview"], ["button", "formtarget", "formTarget", "foreign-frame", "preview", "", "preview"]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[cfg(feature = "devtools")]
#[test]
fn date_and_time_controls_only_trigger_implicit_submission_via_the_default_button() {
    let mut vm = new_parsed_test_vm(
        "https://date-time-enter-activation.test/",
        r#"<!doctype html><form><input id="query"><input id="picker"><button>Go</button></form>"#,
    );
    vm.eval(
        r#"
        const form = document.querySelector('form');
        const button = form.querySelector('button');
        const picker = form.querySelector('#picker');
        const events = [];
        form.onbeforeinput = e => events.push('edit:' + e.target.id);
        button.onclick = () => events.push('click');
        form.onsubmit = e => {
          e.preventDefault();
          events.push(e.submitter === button ? 'button' : 'direct');
        };
        function prepare(kind, target, withButton) {
          picker.type = kind;
          if (withButton) form.append(button);
          else button.remove();
          document.getElementById(target).focus();
          events.length = 0;
        }
    "#,
    )
    .unwrap();

    for kind in ["date", "month", "week", "time", "datetime-local"] {
        for (target, button, expected) in [
            ("query", false, "edit:query,direct"),
            ("picker", false, ""),
            ("picker", true, "click,button"),
        ] {
            vm.eval(&format!("prepare('{kind}', '{target}', {button})"))
                .unwrap();
            vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
                .unwrap();
            assert_eq!(
                vm.eval("events.join()").unwrap(),
                expected,
                "{kind} {target} {button}"
            );
        }
    }
}

#[test]
fn empty_label_for_suppresses_implicit_association_and_click_forwarding() {
    let mut vm = new_parsed_test_vm("https://labels.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  for (const doc of [document, document.implementation.createHTMLDocument()]) {
    const form = doc.body.appendChild(doc.createElement('form'));
    form.innerHTML = '<label for=""><input type="checkbox" id=""></label>';
    const label = form.firstChild;
    const input = label.firstChild;
    const labels = input.labels;
    function check(associated) {
      if (label.control !== (associated ? input : null)) throw Error('control');
      if (label.form !== (associated ? form : null)) throw Error('form');
      if (labels.length !== Number(associated) || (associated && labels[0] !== label))
        throw Error('live labels');
    }
    check(false);
    input.id = 'box';
    check(false);
    label.removeAttribute('for');
    check(true);
    label.htmlFor = '';
    check(false);
    if (doc === document) {
      label.click();
      if (input.checked) throw Error('forwarded click for empty for');
    }
    label.htmlFor = 'box';
    check(true);
    if (doc === document) {
      label.click();
      if (!input.checked) throw Error('missing forwarded click');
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
fn labels_follow_connected_controls_owner_document_across_child_frames() {
    for depth in [1, 2] {
        let mut vm = new_parsed_test_vm(
            "https://child-labels.test/",
            "<!doctype html><label for=note>Parent</label><input id=note>",
        );
        let result = vm.eval(&format!(r#"
(() => {{
  const assert = (condition, message) => {{ if (!condition) throw new Error(message); }};
  let child = document;
  for (let i = 0; i < {depth}; ++i) {{
    const frame = child.createElement('iframe');
    frame.srcdoc = '<!doctype html><body></body>';
    child.body.appendChild(frame);
    child = frame.contentDocument;
  }}
  child.body.innerHTML = '<label id=explicit for=note>Note</label><label id=implicit>Implicit<input id=note></label>';
  const input = child.getElementById('note');
  const labels = input.labels;
  assert(Array.from(labels, label => label.id).join(',') === 'explicit,implicit', 'child labels in tree order');
  assert(child.getElementById('explicit').control === input, 'reverse association');
  assert(document.getElementById('note').labels[0].textContent === 'Parent', 'parent association stays separate');
  child.getElementById('explicit').htmlFor = 'other';
  assert(labels.length === 1 && labels[0].id === 'implicit', 'existing NodeList updates after htmlFor mutation');
  input.type = 'hidden';
  assert(input.labels === null && labels.length === 0, 'non-labelable input');
  input.type = 'text';
  assert(labels.length === 1, 'restored labelability');
  const host = child.createElement('div');
  child.body.appendChild(host);
  const shadow = host.attachShadow({{mode:'open'}});
  shadow.innerHTML = '<label for=note>Shadow</label><input id=note>';
  const shadowInput = shadow.querySelector('input');
  assert(shadowInput.labels.length === 1 && shadowInput.labels[0].textContent === 'Shadow', 'shadow tree association');
  assert(input.labels.length === 1, 'shadow labels do not cross tree scopes');
  child.body.appendChild(input);
  assert(labels.length === 0, 'moving out of the implicit label updates the existing NodeList');
  child.getElementById('explicit').htmlFor = 'note';
  assert(labels.length === 1 && labels[0].id === 'explicit', 'association stays in the child Document after moving');
  return 'ok';
}})()
"#)).expect("child frame label lists must use the control's current Document");
        assert_eq!(result, "ok");
    }
}

#[test]
fn object_set_custom_validity_updates_validity_state() {
    let mut vm = new_storage_test_vm("https://object-custom-validity.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const object = document.createElement('object');
  const states = [];
  const capture = () => states.push(`${object.validity.customError}:${object.validity.valid}`);

  capture();
  object.setCustomValidity('custom error');
  capture();
  object.setCustomValidity('');
  capture();

  return states.join('|');
})()
"#,
        )
        .expect("object custom validity should evaluate");

    assert_eq!(result, "false:true|true:false|false:true");
}

#[test]
fn input_type_enumerated_attribute_preserves_raw_value_and_exposes_canonical_state() {
    let mut vm = new_storage_test_vm("https://input-type-enumerated-attribute.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const input = document.createElement('input');
  const results = [];
  for (const value of ['EMAIL', ' datetime-local ', 'unknown', 'datetime-local']) {
    input.type = value;
    results.push(`${input.type}/${input.getAttribute('type')}`);
  }
  input.removeAttribute('type');
  results.push(`${input.type}/${input.getAttribute('type')}`);
  return results.join('|');
})()
"#,
        )
        .expect("input type enumerated attribute should evaluate");

    assert_eq!(
        result,
        "email/EMAIL|text/ datetime-local |text/unknown|datetime-local/datetime-local|text/null"
    );
}

#[test]
fn email_value_keeps_ascii_domain_case_and_literal_percent_sequences() {
    let mut vm = new_storage_test_vm("https://email-ascii.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            const input = document.createElement('input');
            input.type = 'email';
            input.multiple = true;
            input.value = ' User@EXAMPLE.TEST , User@%65xample.test , User@exämple%2e.test ';
            return input.value;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "User@EXAMPLE.TEST,User@%65xample.test,User@exämple%2e.test"
    );
}

#[test]
fn email_multiple_value_sanitization_tracks_attribute_state() {
    let mut vm = new_storage_test_vm("https://email-multiple-sanitization.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const input = document.createElement('input');
  input.type = 'email';
  input.multiple = true;
  input.value = '  first@example.com  , second@example.test  ';
  const multipleValue = input.value;

  input.multiple = false;
  input.value = 'first@example.com , second@example.test';
  const singleValue = input.value;

  input.multiple = true;
  const multipleAfterToggle = input.value;

  const idn = document.createElement('input');
  idn.setAttribute('value', 'test@exämle.com');
  idn.type = 'email';
  const idnSingle = idn.value;
  idn.multiple = true;
  idn.value = 'test@exämle.com, user@お.com';
  return [multipleValue, singleValue, multipleAfterToggle, idnSingle, idn.value].join('|');
})()
"#,
        )
        .expect("email multiple sanitizer probe should evaluate");

    assert_eq!(
        result,
        "first@example.com,second@example.test|first@example.com , second@example.test|first@example.com,second@example.test|test@xn--exmle-hra.com|test@xn--exmle-hra.com,user@xn--t8j.com"
    );
}

#[test]
fn readonly_controls_match_validity_pseudo_without_will_validate() {
    let mut vm = new_storage_test_vm("https://readonly-validity-pseudo.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const input = document.createElement('input');
  input.type = 'number';
  input.min = '1';
  input.max = '10';
  input.value = '12';
  input.readOnly = true;
  body.appendChild(input);

  const textarea = document.createElement('textarea');
  textarea.required = true;
  textarea.readOnly = true;
  body.appendChild(textarea);

  return [
    input.willValidate,
    input.matches(':valid'),
    input.matches(':invalid'),
    input.matches(':in-range'),
    input.matches(':out-of-range'),
    textarea.willValidate,
    textarea.matches(':valid'),
    textarea.matches(':invalid')
  ].join('|');
})()
"#,
        )
        .expect("readonly validity pseudo should evaluate");

    assert_eq!(result, "false|true|false|false|false|false|true|false");
}

#[test]
fn form_scalar_setters_apply_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://form-scalar-setters-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      if (value === '') {
        return '<empty>';
      }
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };

  const input = document.createElement('input');
  const textarea = document.createElement('textarea');
  const form = document.createElement('form');
  const output = document.createElement('output');
  const button = document.createElement('button');
  const fieldset = document.createElement('fieldset');
  const label = document.createElement('label');
  const select = document.createElement('select');
  const option = document.createElement('option');
  option.value = 'a';
  option.text = 'A';
  select.append(option);

  const detached = new DOMParser().parseFromString(
    '<select id="s"><option id="o" value="a">A</option></select>',
    'text/html'
  );
  const detachedSelect = detached.getElementById('s');
  const detachedOption = detached.getElementById('o');

  return [
    probe(() => input.setCustomValidity()),
    probe(() => input.setCustomValidity(Symbol())),
    probe(() => input.setCustomValidity({ toString() { throw new RangeError('validity'); } })),
    probe(() => { input.setCustomValidity('bad\r\nmessage'); return input.validationMessage; }),
    probe(() => { option.value = Symbol(); }),
    probe(() => { option.text = { toString() { throw new RangeError('text'); } }; }),
    probe(() => { option.value = undefined; return option.value; }),
    probe(() => { option.text = null; return option.text; }),
    probe(() => { select.value = Symbol(); }),
    probe(() => { detachedOption.value = Symbol(); }),
    probe(() => { detachedSelect.value = { toString() { throw new RangeError('select'); } }; }),
    probe(() => { detachedOption.value = undefined; return detachedOption.value; }),
    probe(() => { input.value = Symbol(); }),
    probe(() => { input.value = null; return input.value; }),
    probe(() => { input.defaultValue = Symbol(); }),
    probe(() => { input.defaultValue = null; return input.defaultValue; }),
    probe(() => { input.type = { toString() { return 'EMAIL'; } }; return `${input.type}/${input.getAttribute('type')}`; }),
    probe(() => { input.type = Symbol(); }),
    probe(() => { textarea.value = null; return textarea.value; }),
    probe(() => { textarea.value = Symbol(); }),
    probe(() => { textarea.defaultValue = { toString() { throw new RangeError('textarea'); } }; }),
    probe(() => { form.method = Symbol(); }),
    probe(() => { form.method = { toString() { return 'POST'; } }; return `${form.method}/${form.getAttribute('method')}`; }),
    probe(() => { form.method = 'put'; return `${form.method}/${form.getAttribute('method')}`; }),
    probe(() => { form.enctype = 'TEXT/PLAIN'; return `${form.enctype}/${form.getAttribute('enctype')}`; }),
    probe(() => { form.encoding = 'MULTIPART/FORM-DATA'; return `${form.encoding}/${form.getAttribute('enctype')}`; }),
    probe(() => { output.value = Symbol(); }),
    probe(() => { output.value = undefined; return output.value; }),
    probe(() => { output.defaultValue = null; return output.defaultValue; }),
    probe(() => { output.defaultValue = { toString() { throw new RangeError('output'); } }; }),
    probe(() => { input.accept = Symbol(); }),
    probe(() => { input.placeholder = null; return input.placeholder; }),
    probe(() => { input.pattern = { toString() { throw new RangeError('pattern'); } }; }),
    probe(() => { input.formMethod = 'POST'; return `${input.formMethod}/${input.getAttribute('formmethod')}`; }),
    probe(() => { input.formMethod = 'DIALOG'; return `${input.formMethod}/${input.getAttribute('formmethod')}`; }),
    probe(() => { input.formEnctype = 'TEXT/PLAIN'; return `${input.formEnctype}/${input.getAttribute('formenctype')}`; }),
    probe(() => { form.name = null; return form.name; }),
    probe(() => { form.action = { toString() { throw new RangeError('action'); } }; }),
    probe(() => { select.name = Symbol(); }),
    probe(() => { option.name = undefined; return option.name; }),
    probe(() => { label.htmlFor = { toString() { throw new RangeError('label'); } }; }),
    probe(() => { label.htmlFor = undefined; return label.htmlFor; }),
    probe(() => { fieldset.name = Symbol(); }),
    probe(() => { button.type = Symbol(); }),
    probe(() => { button.formMethod = 'DIALOG'; return `${button.formMethod}/${button.getAttribute('formmethod')}`; }),
    probe(() => { button.formEnctype = 'MULTIPART/FORM-DATA'; return `${button.formEnctype}/${button.getAttribute('formenctype')}`; }),
    probe(() => { button.type = 'RESET'; return `${button.type}/${button.getAttribute('type')}`; })
  ].join('|');
})()
"#,
        )
        .expect("form scalar setters should apply WebIDL conversion");

    assert_eq!(
        result,
        "throw:TypeError|throw:TypeError|throw:RangeError|bad\nmessage|throw:TypeError|throw:RangeError|undefined|null|throw:TypeError|throw:TypeError|throw:RangeError|undefined|throw:TypeError|<empty>|throw:TypeError|null|email/EMAIL|throw:TypeError|<empty>|throw:TypeError|throw:RangeError|throw:TypeError|post/POST|get/put|text/plain/TEXT/PLAIN|multipart/form-data/MULTIPART/FORM-DATA|throw:TypeError|undefined|null|throw:RangeError|throw:TypeError|null|throw:RangeError|post/POST|get/DIALOG|text/plain/TEXT/PLAIN|null|throw:RangeError|throw:TypeError|undefined|throw:RangeError|undefined|throw:TypeError|throw:TypeError|dialog/DIALOG|multipart/form-data/MULTIPART/FORM-DATA|reset/RESET"
    );
}
#[test]
fn common_element_reflected_setters_apply_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://common-reflected-setters-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      if (value === '') {
        return '<empty>';
      }
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };

  const anchor = document.createElement('a');
  const script = document.createElement('script');
  const image = document.createElement('img');
  const quote = document.createElement('blockquote');
  const time = document.createElement('time');
  const track = document.createElement('track');

  return [
    probe(() => { anchor.target = Symbol(); }),
    probe(() => { anchor.type = null; return anchor.type; }),
    probe(() => { anchor.text = { toString() { throw new RangeError('anchor'); } }; }),
    probe(() => { anchor.text = undefined; return anchor.text; }),
    probe(() => { script.type = Symbol(); }),
    probe(() => { script.nonce = null; return script.nonce; }),
    probe(() => { script.text = { toString() { throw new RangeError('script'); } }; }),
    probe(() => { script.text = undefined; return script.text; }),
    probe(() => { image.alt = Symbol(); }),
    probe(() => { image.loading = null; return image.loading; }),
    probe(() => { quote.cite = { toString() { throw new RangeError('quote'); } }; }),
    probe(() => { quote.cite = undefined; return quote.cite; }),
    probe(() => { time.dateTime = Symbol(); }),
    probe(() => { time.dateTime = null; return time.dateTime; }),
    probe(() => { track.kind = Symbol(); }),
    probe(() => { track.kind = 'CAPTIONS'; return `${track.kind}/${track.getAttribute('kind')}`; })
  ].join('|');
})()
"#,
        )
        .expect("common reflected setters should apply WebIDL conversion");

    assert_eq!(
        result,
        "throw:TypeError|null|throw:RangeError|undefined|throw:TypeError|null|throw:RangeError|undefined|throw:TypeError|null|throw:RangeError|https://common-reflected-setters-webidl.test/undefined|throw:TypeError|null|throw:TypeError|captions/CAPTIONS"
    );
}
#[test]
fn table_row_section_index_uses_its_parent_row_collection() {
    let mut vm = new_storage_test_vm("https://table-section-row-index.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const table = document.createElement('table');
  const direct = document.createElement('tr');
  const body = document.createElement('tbody');
  const firstBody = document.createElement('tr');
  const secondBody = document.createElement('tr');
  table.append(direct, body);
  body.append(firstBody, secondBody);
  const html = document.appendChild(document.createElement('html'));
  html.appendChild(document.createElement('body')).appendChild(table);
  return [
    direct.rowIndex,
    direct.sectionRowIndex,
    firstBody.rowIndex,
    firstBody.sectionRowIndex,
    secondBody.rowIndex,
    secondBody.sectionRowIndex
  ].join('|');
})()
"#,
        )
        .expect("table row index semantics should evaluate");

    assert_eq!(result, "0|0|1|0|2|1");
}
#[test]
fn global_element_attribute_setters_apply_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://global-element-attrs-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };

  const element = document.createElement('div');
  const namedControl = document.createElement('input');
  let idCalls = 0;
  let tabIndexCalls = 0;

  return [
    probe(() => { element.id = Symbol('id'); }),
    probe(() => {
      element.id = {
        toString() {
          idCalls += 1;
          return 'hero';
        }
      };
      return `${element.id}:${element.getAttribute('id')}:${idCalls}`;
    }),
    probe(() => { element.id = { toString() { throw new RangeError('id'); } }; }),
    probe(() => { element.className = null; return element.className; }),
    probe(() => { element.className = undefined; return element.getAttribute('class'); }),
    probe(() => { element.className = Symbol('class'); }),
    probe(() => { namedControl.name = { toString() { return 'field'; } }; return namedControl.name; }),
    probe(() => { namedControl.name = Symbol('name'); }),
    probe(() => { element.dir = null; return element.dir; }),
    probe(() => { element.dir = { toString() { throw new RangeError('dir'); } }; }),
    probe(() => {
      element.tabIndex = {
        valueOf() {
          tabIndexCalls += 1;
          return '4.9';
        }
      };
      return `${element.tabIndex}:${element.getAttribute('tabindex')}:${tabIndexCalls}`;
    }),
    probe(() => { element.tabIndex = null; return element.tabIndex; }),
    probe(() => { element.tabIndex = Symbol('tab'); }),
    probe(() => { element.tabIndex = { valueOf() { throw new RangeError('tab'); } }; })
  ].join('|');
})()
"#,
        )
        .expect("global element attribute setters should apply WebIDL conversion");

    // The `dir` IDL attribute is "limited to only known values" (HTML spec):
    // setter coerces `null` to the JS string "null" and writes it as the
    // content attribute, but the getter canonicalises any non-keyword value
    // back to the empty string. The eighth probe therefore reads "" rather
    // than "null" — getAttribute('dir') still returns "null".
    assert_eq!(
        result,
        "throw:TypeError|hero:hero:1|throw:RangeError|null|undefined|throw:TypeError|field|throw:TypeError||throw:RangeError|4:4:1|0|throw:TypeError|throw:RangeError"
    );
}
#[test]
fn url_reflected_setters_apply_usvstring_conversion() {
    let mut vm = new_storage_test_vm("https://url-reflected-setters-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };

  const anchor = document.createElement('a');
  const iframe = document.createElement('iframe');
  const image = document.createElement('img');
  const script = document.createElement('script');
  const video = document.createElement('video');
  const codes = value => Array.from(value).map(ch => ch.codePointAt(0)).join(',');

  return [
    probe(() => { anchor.href = Symbol(); }),
    probe(() => { anchor.href = { toString() { throw new RangeError('anchor'); } }; }),
    probe(() => { anchor.href = null; return anchor.getAttribute('href'); }),
    probe(() => { iframe.src = Symbol(); }),
    probe(() => { iframe.src = undefined; return iframe.getAttribute('src'); }),
    probe(() => { iframe.srcdoc = Symbol(); }),
    probe(() => { iframe.srcdoc = null; return iframe.getAttribute('srcdoc'); }),
    probe(() => { image.src = { toString() { throw new RangeError('image'); } }; }),
    probe(() => { image.src = '\uD800x'; return codes(image.getAttribute('src')); }),
    probe(() => { script.src = Symbol(); }),
    probe(() => { script.src = null; return script.getAttribute('src'); }),
    probe(() => { script.src = undefined; return script.getAttribute('src'); }),
    probe(() => { script.src = ''; return `${script.hasAttribute('src')}:${script.getAttribute('src')}`; }),
    probe(() => { script.src = '\uD800script'; return codes(script.getAttribute('src')); }),
    probe(() => { video.poster = Symbol(); }),
    probe(() => { video.poster = '\uD800poster'; return codes(video.getAttribute('poster')); })
  ].join('|');
})()
"#,
        )
        .expect("URL reflected setters should apply WebIDL conversion");

    assert_eq!(
        result,
        "throw:TypeError|throw:RangeError|null|throw:TypeError|undefined|throw:TypeError|null|throw:RangeError|65533,120|throw:TypeError|null|undefined|true:|65533,115,99,114,105,112,116|throw:TypeError|65533,112,111,115,116,101,114"
    );
}

#[test]
fn input_pattern_uses_whole_value_matching_across_validity_apis() {
    let mut vm = new_parsed_test_vm(
        "https://input-pattern-uses-whole-value-matching.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const input = document.createElement("input");
                const form = document.createElement("form");
                form.appendChild(input);
                for (const [pattern, value, mismatch] of [
                    ["\\d+", "123", false], ["\\d+", "x123", true],
                    ["([a-z])\\1", "aa", false], ["([a-z])\\1", "ab", true],
                    ["(?=.*[0-9]).+", "abc1", false], ["(?=.*[0-9]).+", "abc", true],
                ]) {
                    input.pattern = pattern;
                    input.value = value;
                    check(input.validity.patternMismatch === mismatch, value + " mismatch");
                    check(input.checkValidity() === !mismatch && form.checkValidity() === !mismatch, value);
                    check(input.matches(":invalid") === mismatch, value + " selector");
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
fn live_input_pattern_uses_ecmascript_regexp_semantics() {
    let mut vm = new_storage_test_vm("https://live-pattern-regexp.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const same = document.createElement('input');
  same.pattern = '([a-z])\\1';
  same.value = 'aa';
  const samePass = `${same.validity.patternMismatch}/${same.checkValidity()}`;
  same.value = 'ab';
  const sameFail = `${same.validity.patternMismatch}/${same.checkValidity()}`;

  const lookahead = document.createElement('input');
  lookahead.pattern = '(?=.*[0-9]).+';
  lookahead.value = 'abc';
  const lookaheadFail = `${lookahead.validity.patternMismatch}/${lookahead.checkValidity()}`;
  lookahead.value = 'abc1';
  const lookaheadPass = `${lookahead.validity.patternMismatch}/${lookahead.checkValidity()}`;

  const substring = document.createElement('input');
  substring.pattern = 'abc';
  substring.value = 'xabc';
  const fullValue = `${substring.validity.patternMismatch}/${substring.checkValidity()}`;

  return [samePass, sameFail, lookaheadFail, lookaheadPass, fullValue].join('|');
})()
"#,
        )
        .expect("live input pattern should use ECMAScript regexp semantics");

    assert_eq!(
        result,
        "false/true|true/false|true/false|false/true|true/false"
    );
}
#[test]
fn live_input_pattern_uses_native_regexp_after_global_mutation() {
    let mut vm = new_storage_test_vm("https://live-pattern-native-regexp.test/");

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.RegExp = function () {
    return { test: () => false };
  };
  RegExp.prototype.test = function () {
    return false;
  };

  const input = document.createElement('input');
  input.pattern = 'abc';
  input.value = 'abc';
  const matchingValue = `${input.validity.patternMismatch}/${input.checkValidity()}`;

  input.value = 'xabc';
  const partialValue = `${input.validity.patternMismatch}/${input.checkValidity()}`;

  input.pattern = '[';
  input.value = 'anything';
  const invalidPattern = `${input.validity.patternMismatch}/${input.checkValidity()}`;

  return [matchingValue, partialValue, invalidPattern].join('|');
})()
"#,
        )
        .expect("live input pattern should use native v8 regexp");

    assert_eq!(result, "false/true|true/false|false/true");
}

#[test]
fn input_pattern_unicode_sets_and_captures_leave_regexp_statics_intact() {
    let mut vm = new_storage_page_task_executor_test_vm("https://input-mark.test/");
    let result = vm
        .eval(
            r#"
document.body.innerHTML = '<iframe id=child></iframe>';
(() => {
  const child = document.getElementById('child').contentWindow;
  for (const realm of [window, child]) {
    const input = realm.document.createElement('input');
    for (const [pattern, value, mismatch] of [
      [String.raw`([a-z])\1`, 'aa', false], [String.raw`([a-z])\1`, 'ab', true],
      ['(?=.*[0-9]).+', 'abc1', false], ['(?=.*[0-9]).+', 'abc', true],
      [String.raw`[\p{ASCII}&&\p{Letter}]+`, 'abc', false],
      [String.raw`[\p{ASCII}&&\p{Letter}]+`, 'é', true],
      [String.raw`[\q{ab|cd}]`, 'ab', false], [String.raw`[\q{ab|cd}]`, 'a', true],
      [String.raw`\p{Emoji}`, '😀', false],
    ]) {
      input.pattern = pattern;
      input.value = value;
      const sentinel = new realm.RegExp('(sentinel)');
      sentinel.exec('a-sentinel-b');
      if (input.validity.patternMismatch !== mismatch || input.checkValidity() === mismatch ||
          realm.RegExp.$1 !== 'sentinel' || realm.RegExp.input !== 'a-sentinel-b') throw Error(pattern + '/' + value);
    }
  }
  return true;
})()
"#,
        )
        .expect("input pattern unicode sets and captures leave regexp statics intact");
    assert_eq!(result, "true");
}

#[test]
fn live_input_pattern_preserves_non_ascii_whitespace_in_email_values() {
    let mut vm = new_storage_test_vm("https://email-pattern-whitespace.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const input = document.createElement('input');
  input.type = 'email';
  input.multiple = true;
  input.pattern = '[ab]@site\\.test';
  function probe(value) {
    input.value = value;
    const {patternMismatch, typeMismatch} = input.validity;
    return [input.value, patternMismatch, typeMismatch];
  }
  const results = [
    probe('\t a@site.test , \f b@site.test '),
    probe('\u00a0a@site.test'),
    probe('a@site.test,\u00a0b@site.test')
  ];
  input.multiple = false;
  results.push(probe('\u00a0a@site.test'));
  return JSON.stringify(results);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::json!([
            ["a@site.test,b@site.test", false, false],
            ["\u{a0}a@site.test", true, true],
            ["a@site.test,\u{a0}b@site.test", true, true],
            ["\u{a0}a@site.test", true, true],
        ])
    );
}

#[test]
fn input_incremental_follows_presence_and_survives_type_changes() {
    let mut vm = new_parsed_test_vm(
        "https://input-incremental-reflection.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const input = document.createElement('input');
  if (input.incremental !== false || 'incremental' in document.createElement('textarea')) return 'default';
  input.setAttribute('incremental', 'false');
  input.type = 'search';
  if (!input.incremental || !input.cloneNode().incremental) return 'presence';
  input.incremental = 0;
  if (input.hasAttribute('incremental')) return 'remove';
  input.incremental = 'false';
  if (input.getAttribute('incremental') !== '') return 'reflect';
  input.removeAttribute('incremental');
  const {get} = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'incremental');
  try { get.call(document.body); return 'receiver'; } catch (e) { if (!(e instanceof TypeError)) throw e; }
  return get.call(input) === false ? 'ok' : 'removed';
})()
"##,
        )
        .expect("reflect incremental across input type changes");
    assert_eq!(result, "ok");
}

#[test]
fn pattern_applicability_tracks_input_type_and_multiple_email_values_across_documents() {
    let mut vm = new_storage_page_task_executor_test_vm("https://pattern-pattyp.test/");
    let result = vm
        .eval(
            r#"
document.body.innerHTML = '<iframe id=child></iframe>';
(() => {
  const rows = [], H = 'http://www.w3.org/1999/xhtml';
  const realms = [['main', globalThis], ['child', document.querySelector('#child').contentWindow]];
  const originals = realms.map(([name, win]) => ({name, ctor: win.RegExp, exec: win.RegExp.prototype.exec}));
  const statics = ['input', 'lastMatch', 'lastParen', 'leftContext', 'rightContext', '$1', '$2', '$3', '$4', '$5', '$6', '$7', '$8', '$9'];
  const seed = () => {
    for (const {name, ctor, exec} of originals) exec.call(new ctor('(sentinel)-('+name+')'), 'before-sentinel-'+name+'-after');
    return originals.map(({ctor}) => statics.map(key => ctor[key]));
  };
  const unchanged = before => originals.every(({ctor}, index) => statics.every((key, field) => ctor[key] === before[index][field]));
  const check = (name, body) => {
    try {rows.push({name, passed: body() === true});}
    catch (error) {rows.push({name, passed: false, error: String(error)});}
  };
  for (const [ownerName, owner] of realms) for (const flavor of ['live', 'html', 'parsed', 'xml']) {
    const doc = flavor === 'live' ? owner.document : flavor === 'html' ? owner.document.implementation.createHTMLDocument('patterns') :
      flavor === 'parsed' ? new owner.DOMParser().parseFromString('<!doctype html><body>', 'text/html') :
      owner.document.implementation.createDocument(H, 'html');
    const holder = (doc.body || doc.documentElement).appendChild(doc.createElementNS(H, 'div'));
    const form = holder.appendChild(doc.createElementNS(H, 'form'));
    const input = form.appendChild(doc.createElementNS(H, 'input'));
    input.addEventListener('invalid', event => event.preventDefault());
    try {
      for (const [calleeName, callee] of realms) {
        const typed = [
          ...['text', 'search', 'tel', 'password'].flatMap(type => [[type, '(a)\\1', 'aa', false], [type, '(a)\\1', 'ab', true]]),
          ['url', 'https://example\\.test/', 'https://example.test/', false],
          ['url', 'https://example\\.test/', 'https://other.test/', true],
          ['email', '[a-z]+@example\\.test', 'a@example.test', false],
          ['email', '[a-z]+@example\\.test', 'a@other.test', true],
          ...[['number', '123'], ['date', '2026-10-22'], ['color', '#ff0000'], ['range', '50'], ['checkbox', 'x'], ['hidden', 'x']].map(([type, value]) => [type, 'never-matches', value, false]),
        ];
        for (const [type, pattern, value, expected] of typed) {
          input.type = type; input.multiple = false; input.pattern = pattern; input.value = value;
          check(`${ownerName}/${flavor}/${calleeName}/type/${type}/${value}`, () => {
            const before = seed();
            const state = Object.getOwnPropertyDescriptor(callee.HTMLInputElement.prototype, 'validity').get.call(input);
            return state.patternMismatch === expected && state.valid !== expected &&
              callee.HTMLInputElement.prototype.checkValidity.call(input) !== expected && unchanged(before);
          });
        }
        input.type = 'email'; input.multiple = true; input.pattern = '[a-z]+@example\\.test';
        for (const [value, expected] of [['a@example.test,b@example.test', false], ['a@example.test, b@other.test', true], ['', false]]) {
          input.value = value;
          check(`${ownerName}/${flavor}/${calleeName}/multiple/${value}`, () => {
            const before = seed();
            const state = Object.getOwnPropertyDescriptor(callee.HTMLInputElement.prototype, 'validity').get.call(input);
            return state.patternMismatch === expected && state.valid !== expected &&
              callee.HTMLInputElement.prototype.checkValidity.call(input) !== expected && unchanged(before);
          });
        }
      }
    } finally {
      holder.remove();
    }
  }
  return JSON.stringify(rows.filter(row => !row.passed));
})()
"#,
        )
        .expect("pattern applicability tracks input type and multiple email values across documents");
    assert_eq!(result, "[]");
}

#[test]
fn live_input_pattern_checks_each_email_against_the_current_pattern() {
    let mut vm = new_storage_test_vm("https://email-pattern.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const input = document.createElement('input');
  input.type = 'email';
  input.multiple = true;
  const pattern = '.*@site\\.test';
  const validity = () => `${input.validity.patternMismatch}/${input.checkValidity()}`;
  input.pattern = pattern;
  input.value = 'one@site.test,two@site.test';
  const bothMatch = validity();
  input.value = 'one@site.test,two@other.test';
  const secondMismatch = validity();

  // The full-match wrapper would balance this invalid pattern's parentheses.
  input.setAttributeNS(null, 'pattern', 'prefix)|(suffix');
  const invalidPattern = validity();
  input.removeAttribute('pattern');
  const removedPattern = validity();
  input.pattern = pattern;
  return [bothMatch, secondMismatch, invalidPattern, removedPattern, validity()].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "false/true|true/false|false/true|false/true|true/false"
    );
}

#[test]
fn live_input_pattern_drives_dom_selector_apis() {
    let mut vm = new_storage_test_vm("https://live-pattern-selectors.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.createElement('div');
  root.id = 'patterns';
  root.innerHTML =
    '<input id="bad" value="AAA" pattern="[0-9][A-Z]{3}">' +
    '<input id="good" value="0AAA" pattern="[0-9][A-Z]{3}">';
  const ids = selector =>
    [...root.querySelectorAll(selector)].map(element => element.id).join(',');
  const bad = root.querySelector('#bad');
  const good = root.querySelector('#good');
  const initial = [
    ids(':valid'),
    ids(String.raw`:\76 alid`),
    ids(':invalid'),
    root.querySelector('input:invalid').id,
    bad.matches('input#bad:invalid'),
    good.matches('#good:valid'),
    bad.closest('div:has(> input#bad:invalid)').id
  ];

  bad.value = '0BBB';
  good.value = 'BBB';

  const advanced = document.createElement('input');
  advanced.id = 'advanced';
  advanced.pattern = '([a-z])\\1';
  advanced.value = 'ab';
  root.append(advanced);

  return [
    ...initial,
    ids(':valid'),
    ids(':invalid'),
    advanced.matches('#advanced:invalid'),
    root.querySelector('#advanced:invalid').id
  ].join('|');
})()
"#,
        )
        .expect("live input patterns should drive DOM selector APIs");

    assert_eq!(
        result,
        "good|good|bad|bad|true|true|patterns|bad|good,advanced|true|advanced"
    );
}

#[test]
fn writing_option_selected_refreshes_single_select_contents() {
    let mut vm = new_parsed_test_vm(
        "https://selectedcontent-reassignment.test/",
        "<!doctype html><select><button><selectedcontent></selectedcontent></button>\
         <option selected><b>one</b></option><option>two</option></select>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const select = document.querySelector('select');
  const content = select.querySelector('selectedcontent');
  const [one, two] = select.options;

  select.selectedIndex = 0;
  one.firstChild.textContent = 'updated';
  const beforeAssignment = content.innerHTML;
  one.selected = true;
  const afterSelectedAssignment = content.innerHTML;

  one.firstChild.textContent = 'updated again';
  two.selected = false;
  return [beforeAssignment, afterSelectedAssignment, content.innerHTML,
          one.selected, two.selected].join('|');
})()
"#,
        )
        .expect("option.selected assignments should update the selected option's contents");
    assert_eq!(
        result,
        "<b>one</b>|<b>updated</b>|<b>updated again</b>|true|false"
    );
}

#[test]
fn detached_select_and_option_track_selection_state() {
    let mut vm = new_storage_test_vm("https://detached-select-state.test/path/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><body><select id="select">' +
      '<option id="a" value="a">A</option>' +
      '<option id="b" value="b" selected>B</option>' +
      '<option id="c">Three Text</option>' +
    '</select></body></html>',
    'text/html'
  );
  const select = doc.getElementById('select');
  const a = doc.getElementById('a');
  const b = doc.getElementById('b');
  const c = doc.getElementById('c');
  const out = [];
  out.push(select.selectedIndex + ':' + select.value + ':' + [a.selected, b.selected, c.selected].join(','));
  select.selectedIndex = 2;
  out.push(select.selectedIndex + ':' + select.value + ':' + [a.selected, b.selected, c.selected].join(','));
  a.selected = true;
  out.push(select.selectedIndex + ':' + select.value + ':' + [a.selected, b.selected, c.selected].join(','));
  a.selected = false;
  out.push(select.selectedIndex + ':' + select.value + ':' + [a.selected, b.selected, c.selected].join(','));
  select.value = 'b';
  b.defaultSelected = false;
  out.push(select.selectedIndex + ':' + select.value + ':' + [a.selected, b.selected, c.selected].join(',') + ':' + b.defaultSelected + ':' + (b.getAttribute('selected') === null));
  select.value = 'missing';
  out.push(select.selectedIndex + ':' + select.value + ':' + [a.selected, b.selected, c.selected].join(','));
  return out.join('|');
})()
"#,
        )
        .expect("detached select and option should track selection state");

    assert_eq!(
        result,
        "1:b:false,true,false|2:Three Text:false,false,true|0:a:true,false,false|0:a:true,false,false|1:b:false,true,false:false:true|-1::false,false,false"
    );
}

#[test]
fn form_controls_named_item_owns_the_radio_list_semantics_and_checks_receivers() {
    let mut vm = new_parsed_test_vm(
        "https://form-controls-named-item-overload.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const form = document.createElement('form');
  form.innerHTML = '<input id="pair" name="pair"><button name="pair"></button>';
  const controls = form.elements;
  const proto = HTMLFormControlsCollection.prototype;
  const descriptor = Object.getOwnPropertyDescriptor(proto, 'namedItem');
  if (!descriptor || !descriptor.enumerable || descriptor.value.length !== 1) return 'descriptor';
  const base = HTMLCollection.prototype.namedItem;
  const own = descriptor.value;
  if (base === own || base.call(controls, 'pair') !== form.firstChild) return 'base lookup';
  const list = own.call(controls, 'pair');
  if (!(list instanceof RadioNodeList) || list.length !== 2) return 'duplicates';
  form.lastChild.remove();
  if (list.length !== 1 || controls.namedItem('pair') !== form.firstChild) return 'live';
  if (controls.namedItem('') !== null) return 'empty';
  let reads = 0;
  try { own.call(form.children, {toString() { ++reads; return 'pair'; }}); return 'receiver'; }
  catch (e) { if (!(e instanceof TypeError)) throw e; }
  return reads ? 'converted' : 'ok';
})()
"##,
        )
        .expect("give HTMLFormControlsCollection its own namedItem operation");
    assert_eq!(result, "ok");
}

#[test]
fn option_nearest_ancestor_select_controls_list_form_index_and_selectedness() {
    let mut vm = new_storage_test_vm("https://option-nearest-select.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const form = document.createElement('form');
  const parentSelect = document.createElement('select');
  const childSelect = document.createElement('select');
  form.append(parentSelect);
  parentSelect.append(childSelect);
  body.append(form);

  const normalOption = document.createElement('option');
  childSelect.append(normalOption);
  const nestedOption = document.createElement('option');
  normalOption.append(nestedOption);

  const div = document.createElement('div');
  childSelect.append(div);
  const divOption = document.createElement('option');
  div.append(divOption);

  const hr = document.createElement('hr');
  childSelect.append(hr);
  const hrOption = document.createElement('option');
  hr.append(hrOption);

  const datalist = document.createElement('datalist');
  childSelect.append(datalist);
  const datalistOption = document.createElement('option');
  datalist.append(datalistOption);

  const optgroup = document.createElement('optgroup');
  childSelect.append(optgroup);
  const optgroupOption = document.createElement('option');
  optgroup.append(optgroupOption);
  const nestedOptgroup = document.createElement('optgroup');
  optgroup.append(nestedOptgroup);
  const nestedOptgroupOption = document.createElement('option');
  nestedOptgroup.append(nestedOptgroupOption);

  normalOption.selected = true;
  datalistOption.selected = true;

  return JSON.stringify({
    parentLength: parentSelect.length,
    childLength: childSelect.length,
    options: Array.from(childSelect.options, option =>
      option === normalOption ? 'normal' :
      option === divOption ? 'div' :
      option === optgroupOption ? 'optgroup' : 'unexpected'),
    validForms: [normalOption, divOption, optgroupOption].map(option => option.form === form),
    invalidForms: [nestedOption, hrOption, datalistOption, nestedOptgroupOption]
      .map(option => option.form === null),
    indices: [normalOption, divOption, optgroupOption, nestedOption, hrOption,
      datalistOption, nestedOptgroupOption].map(option => option.index),
    normalStillSelected: normalOption.selected
  });
})()
"#,
        )
        .expect("option nearest ancestor select behavior should evaluate");

    assert_eq!(
        result,
        r#"{"parentLength":0,"childLength":3,"options":["normal","div","optgroup"],"validForms":[true,true,true],"invalidForms":[true,true,true,true],"indices":[0,1,2,0,0,0,0],"normalStillSelected":true}"#
    );
}

#[test]
fn select_attribute_changes_keep_the_current_choice() {
    let mut vm = new_storage_html_test_vm("https://select-attribute-selection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const multiple = document.createElement('select');
  multiple.multiple = true;
  multiple.innerHTML = '<option selected>a</option><option selected>b</option><option>c</option>';
  multiple.removeAttributeNS(null, 'multiple');
  const collapsed = multiple.selectedIndex === 0 &&
    multiple.options[0].selected && !multiple.options[1].selected;

  const keepsDisabledChoice = disable => {
    const single = document.createElement('select');
    single.innerHTML = '<optgroup><option>a</option></optgroup><option>b</option>';
    const before = single.selectedIndex;
    disable(single);
    return before === 0 && single.selectedIndex === 0 &&
      single.options[0].selected && single.value === 'a';
  };

  const resized = document.createElement('select');
  resized.innerHTML = '<option>a</option><option>b</option>';
  resized.size = 2;
  resized.multiple = true;
  return JSON.stringify([
    collapsed,
    keepsDisabledChoice(select => { select.options[0].disabled = true; }),
    keepsDisabledChoice(select => select.firstChild.setAttributeNS(null, 'disabled', '')),
    resized.selectedIndex === 0 && resized.value === 'a',
  ]);
})()
"#,
        )
        .expect("select attributes should preserve the current selected option");
    assert_eq!(result, "[true,true,true,true]");
}

#[test]
fn child_document_select_exposes_detached_mutation_surface() {
    let mut vm = new_storage_test_vm("https://child-select-options-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  (document.body || document.documentElement || document).appendChild(frame);
  const doc = frame.contentDocument;
  const select = doc.createElement('select');
  const option = doc.createElement('option');
  select.appendChild(option);
  doc.body.appendChild(select);

  const out = [];
  out.push(`${select.length}:${select.options.length}:${select[0] === option}`);

  select.length = 0;
  out.push(`${select.length}:${select.options.length}:${select.firstChild === null}:${doc.querySelector('select') === select}`);

  const indexed = doc.createElement('option');
  select[0] = indexed;
  out.push(`${select.length}:${select.options.length}:${select[0] === indexed}:${select.options[0] === indexed}`);

  select[0] = null;
  out.push(`${select.length}:${select.options.length}:${select.firstChild === null}`);

  const added = doc.createElement('option');
  select.add(added);
  out.push(`${select.length}:${select.options.length}:${select[0] === added}`);

  select.remove(0);
  out.push(`${select.length}:${select.options.length}:${select.firstChild === null}:${doc.querySelector('select') === select}`);

  const collectionAdded = doc.createElement('option');
  select.options.add(collectionAdded);
  out.push(`${select.length}:${select.options.length}:${select.options[0] === collectionAdded}`);

  select.options.length = 0;
  out.push(`${select.length}:${select.options.length}:${select.firstChild === null}`);

  return out.join('|');
})()
"#,
        )
        .expect("child detached select mutation surface should evaluate");

    assert_eq!(
        result,
        "1:1:true|0:0:true:true|1:1:true:true|0:0:true|1:1:true|0:0:true:true|1:1:true|0:0:true"
    );
}

#[test]
fn option_click_ignores_foreign_multiple_when_deciding_to_toggle() {
    let mut vm = new_parsed_test_vm("https://option-click.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
        (() => {
          const select = document.createElement('select');
          select.innerHTML = '<option selected>one</option><option>two</option>';
          document.body.append(select);
          select.setAttributeNS('urn:other', 'multiple', '');
          const events = [];
          select.oninput = () => events.push('input');
          select.onchange = () => events.push('change');
          select.options[0].click();
          if (events.length || select.selectedIndex !== 0) return false;
          select.setAttributeNS(null, 'multiple', '');
          select.options[0].click();
          return events.join() === 'input,change' && select.selectedIndex === -1;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn option_click_updates_selectedcontent_and_runs_clone_reactions_before_input() {
    let mut vm = new_parsed_test_vm("https://option-click.test/", "<!doctype html><body>");
    let trace = vm
        .eval(
            r#"
(() => {
  const events = [];
  customElements.define('x-label', class extends HTMLElement {
    connectedCallback() {
      if (this.parentElement.localName === 'selectedcontent') events.push('connected');
    }
  });
  const select = document.createElement('select');
  select.size = 4;
  select.innerHTML = `<optgroup><legend><selectedcontent></selectedcontent></legend></optgroup>
    <option selected><x-label>one</x-label></option><option>two</option>`;
  document.body.append(select);
  const content = select.querySelector('selectedcontent');
  const first = select.options[0];
  first.selected = false;
  events.length = 0;
  for (const type of ['input', 'change']) {
    select.addEventListener(type, () => events.push(type + ':' + content.textContent));
  }
  first.click();
  const clone = content.firstChild;
  first.click();
  return JSON.stringify([events, clone !== first.firstChild, clone === content.firstChild]);
})()
"#,
        )
        .unwrap();
    assert_eq!(
        trace,
        r#"[["connected","input:one","change:one"],true,true]"#
    );
}

#[test]
fn select_type_ahead_uses_enabled_labels_and_respects_keypress_cancellation() {
    let mut vm = new_parsed_test_vm(
        "https://select.test/",
        r#"<!doctype html><select><option>Apple</option><optgroup disabled><option>Berry</option></optgroup>
           <option value=b label=" Banana">fruit</option><option>Blueberry</option><option>Blackberry</option>
           <option label="">Éclair</option></select>"#,
    );
    vm.eval(
        r#"
        const select = document.querySelector("select");
        const log = [];
        select.oninput = select.onchange = e => log.push(e.type + ":" + select.value);
        select.focus();
        select.addEventListener("keypress", e => e.preventDefault(), { once: true });
    "#,
    )
    .unwrap();
    for (key, expected) in [
        ("b", "Apple"),
        ("b", "b"),
        ("b", "Blueberry"),
        ("l", "Blueberry"),
        ("a", "Blackberry"),
    ] {
        vm.dispatch_key_event("keydown", key, "", key, 0, false, true)
            .unwrap();
        assert_eq!(vm.eval("select.value").unwrap(), expected);
    }
    vm.eval("select.blur(); select.focus();").unwrap();
    vm.dispatch_key_event("keydown", "e", "KeyE", "e", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("log.join(',')").unwrap(),
        "input:b,change:b,input:Blueberry,change:Blueberry,input:Blackberry,change:Blackberry,input:Éclair,change:Éclair"
    );
}

#[test]
fn select_arrow_keys_update_selectedcontent_before_events() {
    let mut vm = new_parsed_test_vm(
        "https://select.test/",
        "<!doctype html><select id=s><button><selectedcontent></selectedcontent></button>
         <option value=a selected>one</option><option value=b><b>two</b></option></select>",
    );
    vm.eval(
        r#"
        const select = document.getElementById('s');
        const content = select.querySelector('selectedcontent');
        const events = [];
        for (const type of ['input', 'change']) {
          select.addEventListener(type, () => events.push([type, select.value, content.innerHTML]));
        }
        select.focus();
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "ArrowDown", "ArrowDown", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["input","b","<b>two</b>"],["change","b","<b>two</b>"]]"#
    );
}

#[test]
fn option_click_default_action_updates_select_selectedness_and_events() {
    let mut vm = new_storage_test_vm("https://option-click-default-action.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const option = (id, value, selected = false) => {
    const node = document.createElement('option');
    node.id = id;
    node.value = value;
    node.textContent = value.toUpperCase();
    node.defaultSelected = selected;
    node.selected = selected;
    return node;
  };
  const single = document.createElement('select');
  single.id = 'single';
  const singleA = option('singleA', 'a');
  const singleB = option('singleB', 'b');
  single.append(singleA, singleB);
  const multi = document.createElement('select');
  multi.id = 'multi';
  multi.multiple = true;
  const multiA = option('multiA', 'a', true);
  const multiB = option('multiB', 'b');
  multi.append(multiA, multiB);
  const log = [];
  const selectedValues = select => Array.from(select.selectedOptions).map(option => option.value).join('/');
  for (const [name, select] of [['single', single], ['multi', multi]]) {
    select.addEventListener('input', () => log.push(`${name}:input:${selectedValues(select)}`));
    select.addEventListener('change', () => log.push(`${name}:change:${selectedValues(select)}`));
  }
  singleB.click();
  multiB.click();
  multiA.click();
  singleB.click();
  return [
    single.selectedIndex,
    single.value,
    [singleA.selected, singleB.selected].join(','),
    selectedValues(multi),
    [multiA.selected, multiB.selected].join(','),
    log.join(',')
  ].join('|');
})()
"#,
        )
        .expect("option click default action should update select selectedness");

    assert_eq!(
        result,
        "1|b|false,true|b|false,true|single:input:b,single:change:b,multi:input:a/b,multi:change:a/b,multi:input:b,multi:change:b"
    );
}

#[test]
fn option_click_default_action_respects_disabled_optgroup_and_select() {
    let mut vm = new_storage_test_vm("https://option-click-disabled-optgroup.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const html = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || html.appendChild(document.createElement('body'));
  const single = document.createElement('select');
  single.id = 'single';
  single.innerHTML = [
    '<option id="singleA" value="a" selected>A</option>',
    '<optgroup disabled><option id="singleB" value="b">B</option></optgroup>',
    '<option id="singleC" value="c">C</option>'
  ].join('');
  const disabledSelect = document.createElement('select');
  disabledSelect.id = 'disabledSelect';
  disabledSelect.disabled = true;
  disabledSelect.innerHTML = [
    '<option id="disabledA" value="d" selected>D</option>',
    '<option id="disabledB" value="e">E</option>'
  ].join('');
  body.append(single, disabledSelect);

  const log = [];
  for (const select of [single, disabledSelect]) {
    select.addEventListener('input', () => log.push(`${select.id}:input:${select.value}`));
    select.addEventListener('change', () => log.push(`${select.id}:change:${select.value}`));
  }

  document.getElementById('singleB').click();
  document.getElementById('singleC').click();
  document.getElementById('disabledB').click();

  return [
    single.value,
    Array.from(single.options).map(option => option.selected).join(','),
    disabledSelect.value,
    Array.from(disabledSelect.options).map(option => option.selected).join(','),
    log.join(',')
  ].join('|');
})()
"#,
        )
        .expect("disabled option click default action should evaluate");

    assert_eq!(
        result,
        "c|false,false,true|d|true,false|single:input:c,single:change:c"
    );
}

#[test]
fn borrowed_form_data_collections_keep_foreign_file_identity_and_owner_arrays() {
    let mut vm = new_parsed_test_vm(
        "https://formdata-borrowed-collections.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const w = document.body.appendChild(document.createElement('iframe')).contentWindow;
  const data = new w.FormData();
  const file = new File(['demo'], 'note.txt');
  data.append('item', 'one');
  data.append('item', file);
  const p = FormData.prototype;
  const snapshot = p.getAll.call(data, 'item');
  if (!(snapshot instanceof w.Array) || snapshot.length !== 2 || snapshot[1] !== file) return 'snapshot';
  const pairs = p.entries.call(data);
  if (Object.getPrototypeOf(pairs) !== Object.getPrototypeOf(data.entries())) return 'prototype';
  const first = pairs.next().value;
  if (!(first instanceof w.Array) || first.join() !== 'item,one') return 'entry';
  data.append('item', 'late');
  if (pairs.next().value[1] !== file || pairs.next().value[1] !== 'late') return 'cursor';
  return snapshot.length === 2 && pairs.next().done ? 'ok' : 'mutation';
})()
"##,
        )
        .expect("keep FormData snapshots and iterators in the form data realm");
    assert_eq!(result, "ok");
}

#[test]
fn form_data_validates_submitter_type_and_owner_before_dispatching_formdata() {
    let mut vm = new_parsed_test_vm(
        "https://formdata-invalid-submitter-dispatch.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const form = document.createElement('form');
  const other = document.createElement('form');
  const submit = form.appendChild(document.createElement('button'));
  const wrongType = form.appendChild(document.createElement('input'));
  const wrongOwner = other.appendChild(document.createElement('button'));
  const log = [];
  form.onformdata = () => log.push('event');
  for (const target of [wrongType, wrongOwner]) {
    try { new FormData(form, target); }
    catch (error) { log.push(error.name); }
  }
  new FormData(form, submit);
  return log.join();
})()
"#,
        )
        .expect("reject invalid submitters before dispatching formdata");
    assert_eq!(result, "TypeError,NotFoundError,event");
}

#[test]
fn fragment_form_pointer_distinguishes_template_contents_from_descendant_contexts() {
    let mut vm = new_parsed_test_vm(
        "https://forms.test/",
        "<!doctype html><form><template></template></form>",
    );
    vm.eval(
        r#"
(() => {
  const check = (ok, message) => { if (!ok) throw new Error(message); };
  const outer = document.querySelector('form');
  const template = outer.querySelector('template');
  const markup = '<div><form></div><input></form>';
  template.innerHTML = markup;
  check(template.content.querySelector('form'), 'template accepts a form under the outer form');
  check(template.content.querySelector('input').form === null, 'no parser-assigned owner in a fragment');

  template.innerHTML = '<form><div></div></form>';
  const form = template.content.querySelector('form');
  const div = form.querySelector('div');
  div.innerHTML = markup;
  check(!div.querySelector('form'), 'the form inside the template blocks nested forms');
  check(div.querySelector('input').form === form, 'the input belongs to its actual ancestor');

  const range = document.createRange();
  range.selectNodeContents(outer);
  const fragment = range.createContextualFragment('<form><input></form>');
  check(!fragment.querySelector('form'), 'a form context blocks a nested form');
  const input = fragment.querySelector('input');
  check(input.form === null, 'a detached fragment does not inherit the context as owner');
  outer.append(fragment);
  check(input.form === outer, 'insertion associates the input');
})();
        "#,
    )
    .expect("fragment form association");
}

#[test]
fn detached_form_elements_collection_tracks_controls_and_owner_form() {
    let mut vm = new_storage_test_vm("https://detached-form-elements.test/path/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><body>' +
      '<form id="f">' +
        '<input id="email" name="email" value="a">' +
        '<button id="go" name="go"></button>' +
        '<select id="choice" name="choice"><option value="x" selected>X</option></select>' +
        '<div><textarea id="bio" name="bio"></textarea></div>' +
      '</form>' +
      '<input id="loose" name="loose">' +
    '</body></html>',
    'text/html'
  );
  const form = doc.getElementById('f');
  const email = doc.getElementById('email');
  const go = doc.getElementById('go');
  const choice = doc.getElementById('choice');
  const bio = doc.getElementById('bio');
  const loose = doc.getElementById('loose');
  const out = [];
  out.push([
    form.length,
    form.elements.length,
    form.elements[0] === email,
    form.elements.item(1) === go,
    form.elements.namedItem('choice') === choice,
    form.elements.namedItem('bio') === bio,
    email.form === form,
    bio.form === form,
    loose.form === null
  ].join(':'));

  const dynamic = doc.createElement('input');
  dynamic.name = 'dynamic';
  form.appendChild(dynamic);
  out.push([
    form.length,
    form.elements.length,
    form.elements.namedItem('dynamic') === dynamic,
    dynamic.form === form
  ].join(':'));

  const nested = doc.createElement('form');
  const nestedInput = doc.createElement('input');
  nestedInput.name = 'nested';
  nested.appendChild(nestedInput);
  form.appendChild(nested);
  out.push([
    form.length,
    form.elements.length,
    form.elements.namedItem('nested') === null,
    nested.length,
    nested.elements.namedItem('nested') === nestedInput,
    nestedInput.form === nested
  ].join(':'));

  form.removeChild(email);
  out.push([
    form.length,
    form.elements.length,
    form.elements.namedItem('email') === null,
    email.form === null
  ].join(':'));
  return out.join('|');
})()
"#,
        )
        .expect("detached form elements should track controls and owner form");

    assert_eq!(
        result,
        "4:4:true:true:true:true:true:true:true|5:5:true:true|5:5:true:1:true:true|4:4:true:true"
    );
}
#[test]
fn explicit_form_references_share_tree_order_for_builtin_and_custom_controls() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {
        class Field extends HTMLElement {
            static formAssociated = true;
            constructor() { super(); this.state = this.attachInternals(); }
        }
        customElements.define('x-owner-field', Field);
        document.body.innerHTML = '<div id=t></div><form id=t></form><form id=outer></form>';
        const [target, parent] = document.querySelectorAll('form');
        const field = document.createElement('x-owner-field');
        const input = document.createElement('input');
        parent.append(input, field);
        const both = expected => input.form === expected && field.state.form === expected;
        if (!both(parent)) return 'ancestor';
        for (const control of [field, input]) control.setAttribute('form', 't');
        if (!both(null)) return 'shadowed';
        document.querySelector('div').remove();
        if (!both(target)) return 'explicit';
        for (const control of [field, input]) control.setAttribute('form', '');
        if (!both(null)) return 'empty';
        for (const control of [field, input]) control.removeAttribute('form');
        return both(parent) ? 'ok' : 'restored';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn shadow_form_control_form_attribute_tracks_shadow_tree_connection() {
    let mut vm = new_parsed_test_vm(
        "https://shadow-form-attribute.test/",
        r#"<html><body><div id="testcontent"><form id="form">form</form><input id="input" form="form"></div></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const out = [];
  const testcontent = document.getElementById('testcontent');
  const host = document.createElement('div');
  const sr = host.attachShadow({ mode: 'open' });
  sr.innerHTML = testcontent.innerHTML;
  const input = sr.getElementById('input');
  const form = sr.getElementById('form');

  out.push(input.form === null);
  testcontent.appendChild(host);
  out.push(input.form === form);
  host.remove();
  out.push(input.form === null);
  testcontent.appendChild(host);
  out.push(input.form === form);
  input.remove();
  out.push(input.form === null);
  sr.appendChild(input);
  out.push(input.form === form);
  form.id = 'foobar';
  out.push(input.form === null);
  form.id = 'form';
  out.push(input.form === form);
  form.remove();
  out.push(input.form === null);
  sr.appendChild(form);
  out.push(input.form === form);
  host.remove();

  const ancestorHost = document.createElement('div');
  const ancestorRoot = ancestorHost.attachShadow({ mode: 'open' });
  ancestorRoot.innerHTML = "<form id='form'><input id='input'></form>";
  const ancestorInput = ancestorRoot.getElementById('input');
  const ancestorForm = ancestorRoot.getElementById('form');

  out.push(ancestorInput.form === ancestorForm);
  ancestorInput.remove();
  out.push(ancestorInput.form === null);
  ancestorForm.appendChild(ancestorInput);
  out.push(ancestorInput.form === ancestorForm);
  ancestorForm.remove();
  out.push(ancestorInput.form === ancestorForm);

  return out.map((value, index) => value ? 'ok' : `fail${index}`).join('|');
})()
"#,
        )
        .expect("shadow form attribute ownership should evaluate");

    assert_eq!(result, "ok|ok|ok|ok|ok|ok|ok|ok|ok|ok|ok|ok|ok|ok");
}
#[test]
fn html_form_named_properties_include_image_fallback_and_new_builtins() {
    let mut vm = new_parsed_test_vm(
        "https://form-named-properties.test/",
        r#"
<!doctype html>
<form id="f">
  <img id="fallback" name="fallback">
  <img id="sharedImg" name="shared">
  <input id="sharedInput" name="shared">
  <input id="requestSubmitControl" name="requestSubmit">
  <input id="reportValidityControl" name="reportValidity">
</form>
"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const form = document.getElementById('f');
  return JSON.stringify({
    fallback: form.fallback === document.getElementById('fallback'),
    controlWins: form.shared === document.getElementById('sharedInput'),
    requestSubmit: form.requestSubmit === document.getElementById('requestSubmitControl'),
    reportValidity: form.reportValidity === document.getElementById('reportValidityControl')
  });
})()
"#,
        )
        .expect("HTMLFormElement named property probe should evaluate");

    assert_eq!(
        result,
        r#"{"fallback":true,"controlWins":true,"requestSubmit":true,"reportValidity":true}"#
    );
}

#[test]
fn form_named_misses_preserve_prototype_and_past_names() {
    let mut vm = new_parsed_test_vm(
        "https://form-named-misses.test/",
        r#"<form id="f"></form><input name="nodeType">"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const form = document.getElementById('f');
  if (form.id !== 'f' || form.nodeType !== 1) return 'prototype';
  const input = document.createElement('input');
  input.name = 'id';
  form.append(input);
  if (form.id !== input) return 'shadow';
  input.name = 'renamed';
  if (form.id !== input || !Object.hasOwn(form, 'id')) return 'past name';
  input.remove();
  if (form.id !== 'f' || Object.hasOwn(form, 'id')) return 'removed';
  return 'ok';
})()
"#,
        )
        .expect("form lookup should evaluate");
    assert_eq!(result, "ok");
}

#[test]
fn html_form_indexed_properties_shadow_prototype_and_reject_delete() {
    let mut vm = new_parsed_test_vm(
        "https://form-indexed-properties.test/",
        r#"
<!doctype html>
<form id="form">
  <input type="radio" name="radio1" id="r1" value="1">
  <input type="radio" name="radio2" id="r2" value="2">
</form>
"#,
    );

    vm.exec(
        r#"
(() => {
  const form = document.getElementById("form");
  const oldItem = form[0];
  const oldDesc = Object.getOwnPropertyDescriptor(form, 0);
  Object.prototype[0] = 5;
  try {
    const deleteResult = delete form[0];
    let strictDelete = "missing";
    try {
      (function () {
        "use strict";
        delete form[0];
      })();
      strictDelete = "no-throw";
    } catch (error) {
      strictDelete = error.name;
    }
    globalThis.__moliFormIndexedDeleteProbe = JSON.stringify({
      initial: oldItem && oldItem.id,
      descriptorValue: oldDesc && oldDesc.value && oldDesc.value.id,
      enumerable: oldDesc && oldDesc.enumerable,
      configurable: oldDesc && oldDesc.configurable,
      writable: oldDesc && oldDesc.writable,
      afterProto: form[0] === oldItem,
      deleteResult,
      afterDelete: form[0] === oldItem,
      strictDelete,
      afterStrictDelete: form[0] === oldItem
    });
  } finally {
    delete Object.prototype[0];
  }
})()
"#,
        None,
    )
    .expect("HTMLFormElement indexed property deletion probe should execute");

    let result = vm
        .eval("globalThis.__moliFormIndexedDeleteProbe")
        .expect("HTMLFormElement indexed property deletion probe result should evaluate");

    assert_eq!(
        result,
        r#"{"initial":"r1","descriptorValue":"r1","enumerable":true,"configurable":true,"writable":false,"afterProto":true,"deleteResult":false,"afterDelete":true,"strictDelete":"TypeError","afterStrictDelete":true}"#
    );
}

#[test]
fn email_multiple_round_trip_distinguishes_pristine_and_dirty_values() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm
        .eval(
            r##"
        (() => {
            const input = document.createElement('input');
            input.type = 'email';
            input.defaultValue = ' a@x.test , b@y.test ';
            input.multiple = true;
            if (input.value !== 'a@x.test,b@y.test') return false;
            input.multiple = false;
            if (input.value !== 'a@x.test , b@y.test') return false;
            input.value = 'c@x.test , d@y.test';
            input.multiple = true;
            input.defaultValue = 'other@example.test';
            input.multiple = false;
            return input.value === 'c@x.test,d@y.test';
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn html_form_indexed_properties_resist_set_define_and_delete_with_proto_index() {
    let mut vm = new_parsed_test_vm(
        "https://form-indexed-delete.test/",
        r#"
<!doctype html>
<form id="form">
  <input id="r1" name="radio1" value="1">
  <input id="r2" name="radio2" value="2">
</form>
"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const form = document.getElementById('form');
  const first = document.getElementById('r1');
  const descriptor = Object.getOwnPropertyDescriptor(form, 0);
  Object.prototype[0] = 5;
  try {
    const objectKeysIncludeZero = Object.keys(form).includes('0');
    const beforeDelete = form[0] === first;
    form[0] = 5;
    const afterSloppySet = form[0] === first;
    let strictSet = 'missing-throw';
    try {
      Function('"use strict"; arguments[0][0] = 5;')(form);
    } catch (error) {
      strictSet = error && error.name;
    }
    const reflectDefine = Reflect.defineProperty(form, 0, { value: 5 });
    const afterReflectDefine = form[0] === first;
    let defineProperty = 'missing-throw';
    try {
      Object.defineProperty(form, 0, { value: 5 });
    } catch (error) {
      defineProperty = error && error.name;
    }
    const deleteResult = delete form[0];
    const afterDelete = form[0] === first;
    let strictDelete = 'missing-throw';
    try {
      Function('"use strict"; arguments[0] && delete arguments[0][0];')(form);
    } catch (error) {
      strictDelete = error && error.name;
    }
    return JSON.stringify({
      descriptorValue: descriptor.value === first,
      enumerable: descriptor.enumerable,
      configurable: descriptor.configurable,
      writable: descriptor.writable,
      objectKeysIncludeZero,
      beforeDelete,
      afterSloppySet,
      strictSet,
      reflectDefine,
      afterReflectDefine,
      defineProperty,
      deleteResult,
      afterDelete,
      strictDelete
    });
  } finally {
    delete Object.prototype[0];
  }
})()
"#,
        )
        .expect("HTMLFormElement indexed delete probe should evaluate");

    assert_eq!(
        result,
        r#"{"descriptorValue":true,"enumerable":true,"configurable":true,"writable":false,"objectKeysIncludeZero":true,"beforeDelete":true,"afterSloppySet":true,"strictSet":"TypeError","reflectDefine":false,"afterReflectDefine":true,"defineProperty":"TypeError","deleteResult":false,"afterDelete":true,"strictDelete":"TypeError"}"#
    );
}

#[test]
fn html_form_indexed_properties_match_wpt_sequence() {
    let mut vm = new_parsed_test_vm(
        "https://form-indexed-properties-wpt-sequence.test/",
        r#"
<!doctype html>
<div id="test">
<form id=form>
<input type="radio" name="radio1" id="r1" value=1>
<input type="radio" name="radio2" id="r2" value=2>
</form>
</div>
"#,
    );

    vm.exec(
        r#"
(() => {
  const out = [];
  function check(condition, label) {
    out.push(condition ? label + ":ok" : label + ":fail");
  }
  var form = document.getElementById("form");
  check(form[0] === document.getElementById("r1"), "first-index-0");
  check(form[1] === document.getElementById("r2"), "first-index-1");
  check(form[2] === undefined, "first-index-2");
  check(form[-1] === undefined, "first-index-negative");

  form = document.getElementById("form");
  var old_item = form[0];
  var old_desc = Object.getOwnPropertyDescriptor(form, 0);
  check(old_desc.value === old_item, "desc-value");
  check(old_desc.enumerable, "desc-enumerable");
  check(old_desc.configurable, "desc-configurable");
  check(!old_desc.writable, "desc-writable");

  Object.prototype[0] = 5;
  const harnessLikeThis = {
    cleanup_callbacks: [],
    _user_defined_cleanup_count: 0,
    _add_cleanup(callback) {
      this.cleanup_callbacks.push(callback);
    },
    add_cleanup(callback) {
      this._user_defined_cleanup_count += 1;
      this._add_cleanup(callback);
    }
  };
  try {
    harnessLikeThis.add_cleanup(function () { delete Object.prototype[0]; });
    check(form[0] === old_item, "after-prototype");
    delete form[0];
    check(form[0] === old_item, "after-delete");
    let strictDelete = "no-throw";
    try {
      (function() { "use strict"; delete form[0]; })();
    } catch (error) {
      strictDelete = error.name;
    }
    check(strictDelete === "TypeError", "strict-delete");
    check(form[0] === old_item, "after-strict-delete");
  } finally {
    delete Object.prototype[0];
  }
  globalThis.__moliFormIndexedWptSequence = out.join("|");
})()
"#,
        None,
    )
    .expect("HTMLFormElement WPT indexed sequence should execute");

    let result = vm
        .eval("globalThis.__moliFormIndexedWptSequence")
        .expect("HTMLFormElement WPT indexed sequence result should evaluate");

    assert_eq!(
        result,
        "first-index-0:ok|first-index-1:ok|first-index-2:ok|first-index-negative:ok|desc-value:ok|desc-enumerable:ok|desc-configurable:ok|desc-writable:ok|after-prototype:ok|after-delete:ok|strict-delete:ok|after-strict-delete:ok"
    );
}

#[test]
fn detached_form_submit_and_reset_methods_use_local_events() {
    let mut vm = new_storage_test_vm("https://detached-form-methods.test/path/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><body>' +
      '<form id="form">' +
        '<input id="text" type="text" name="q" value="test">' +
        '<input id="submitButton" type="submit" value="Go">' +
        '<input id="image" type="image" src="x.png">' +
        '<button id="buttonSubmit">Submit</button>' +
        '<button id="buttonReset" type="reset">Reset</button>' +
        '<button id="buttonButton" type="button">Button</button>' +
        '<input id="emptyFormSubmit" form="" type="submit" value="Empty">' +
        '<select id="choice">' +
          '<option id="a" value="a">A</option>' +
          '<option id="b" value="b" selected>B</option>' +
        '</select>' +
      '</form>' +
      '<form id="other"><input id="otherSubmit" type="submit" value="Other"></form>' +
    '</body></html>',
    'text/html'
  );
  const form = doc.getElementById('form');
  const choice = doc.getElementById('choice');
  const out = [];
  let submitCount = 0;
  let submitTargetMatches = true;
  form.addEventListener('submit', (event) => {
    submitCount++;
    submitTargetMatches &&= event.target === form && event.currentTarget === form && event.cancelable;
    event.preventDefault();
  });

  out.push(typeof form.submit + ':' + typeof form.requestSubmit + ':' + typeof form.reset);
  out.push([
    typeof HTMLFormElement.prototype.submit,
    typeof HTMLFormElement.prototype.requestSubmit,
    typeof HTMLFormElement.prototype.reset,
    typeof HTMLFormElement.prototype.checkValidity,
    typeof HTMLFormElement.prototype.reportValidity
  ].join(':'));
  form.submit();
  HTMLFormElement.prototype.submit.call(form);
  out.push(submitCount);
  form.requestSubmit();
  form.requestSubmit(doc.getElementById('submitButton'));
  form.requestSubmit(doc.getElementById('image'));
  form.requestSubmit(doc.getElementById('buttonSubmit'));
  out.push(submitCount + ':' + submitTargetMatches);

  for (const id of ['text', 'buttonReset', 'buttonButton']) {
    try {
      form.requestSubmit(doc.getElementById(id));
      out.push(id + ':missing');
    } catch (error) {
      out.push(id + ':' + error.name);
    }
  }
  try {
    form.requestSubmit(doc.getElementById('otherSubmit'));
    out.push('other:missing');
  } catch (error) {
    out.push('other:' + error.name);
  }
  const emptyFormSubmit = doc.getElementById('emptyFormSubmit');
  out.push('empty-form-owner:' + (emptyFormSubmit.form === null));
  try {
    form.requestSubmit(emptyFormSubmit);
    out.push('empty-form:missing');
  } catch (error) {
    out.push('empty-form:' + error.name);
  }

  let resetCount = 0;
  form.addEventListener('reset', (event) => {
    resetCount++;
    out.push('reset-event:' + (event.target === form) + ':' + event.cancelable);
  });
  choice.value = 'a';
  form.reset();
  out.push('reset:' + resetCount + ':' + choice.value + ':' + choice.selectedIndex);

  choice.value = 'a';
  form.addEventListener('reset', (event) => event.preventDefault(), { once: true });
  form.reset();
  out.push('prevented-reset:' + choice.value + ':' + choice.selectedIndex);

  return out.join('|');
})()
"#,
        )
        .expect("detached form methods should use local events");

    assert_eq!(
        result,
        "function:function:function|function:function:function:function:function|0|4:true|text:TypeError|buttonReset:TypeError|buttonButton:TypeError|other:NotFoundError|empty-form-owner:true|empty-form:NotFoundError|reset-event:true:true|reset:1:b:1|reset-event:true:true|prevented-reset:a:0"
    );
}

#[test]
fn form_reset_clears_option_selectedness_dirty_flag() {
    let mut vm = new_storage_test_vm("https://form-reset-option-dirty.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const form = document.createElement('form');
  const select = document.createElement('select');
  select.multiple = true;
  const option = document.createElement('option');
  form.append(select);
  select.append(option);

  option.defaultSelected = true;
  option.selected = false;
  form.reset();
  const afterReset = `${option.selected}:${select.selectedIndex}`;

  option.defaultSelected = false;
  const afterDefaultChange = `${option.selected}:${select.selectedIndex}`;
  return `${afterReset}|${afterDefaultChange}`;
})()
"#,
        )
        .expect("form reset option dirty-state probe should evaluate");

    assert_eq!(result, "true:0|false:-1");
}

#[test]
fn form_data_constructor_copies_the_submitter_entry_list_after_formdata_dispatch() {
    let mut vm = new_parsed_test_vm(
        "https://formdata-submitter-event-copy.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const form = document.createElement('form');
  form.innerHTML = '<input name=x value=0><button name=x value=A>A</button>' +
                   '<input name=y value=3><button name=x value=B>B</button>';
  let saved;
  const log = [];
  form.addEventListener('formdata', event => {
    saved = event.formData;
    log.push(saved.getAll('x').join());
    saved.append('x', 'event');
  });
  const data = new FormData(form, form.querySelector('button'));
  saved.append('x', 'later');
  log.push(data !== saved, data.getAll('x').join(), saved.getAll('x').join());
  return log.join('|');
})()
"#,
        )
        .expect("isolate the FormData result after formdata event dispatch");
    assert_eq!(result, "0,A|true|0,A,event|0,A,event,later");
}

#[test]
fn submit_event_keeps_the_form_wrapper_realm_after_adoption() {
    let mut vm = new_storage_html_test_vm("https://elements.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
        const form = child.document.createElement('form');
        const submitter = child.document.createElement('button');
        form.appendChild(submitter);
        child.document.body.appendChild(form);
        document.body.appendChild(form);
        let seen;
        form.addEventListener('submit', event => {
            event.preventDefault();
            seen = event;
        });
        form.requestSubmit(submitter);
        if (!seen || seen.target !== form || seen.submitter !== submitter) return 'identity';
        return Object.getPrototypeOf(seen) === child.SubmitEvent.prototype ? 'ok' : 'realm';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn form_reset_event_uses_form_wrapper_realm_after_cross_frame_move() {
    let mut vm = new_storage_html_test_vm("https://form-reset-event-realm.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sourceFrame = document.createElement("iframe");
  const targetFrame = document.createElement("iframe");
  const parent = document.body || document.documentElement || document;
  parent.appendChild(sourceFrame);
  parent.appendChild(targetFrame);
  const source = sourceFrame.contentWindow;
  const target = targetFrame.contentWindow;
  const form = source.document.createElement("form");
  const input = source.document.createElement("input");
  input.name = "q";
  input.value = "old";
  form.appendChild(input);
  source.document.body.appendChild(form);
  target.document.body.appendChild(form);
  let seen = null;
  form.onreset = event => {
    seen = {
      sameConstructorRealm: event.constructor.constructor === form.constructor.constructor,
      differentFromCallerRealm: event.constructor.constructor !== Function,
      targetMatches: event.target === form,
      currentTargetMatches: event.currentTarget === form,
      cancelable: event.cancelable,
      bubbles: event.bubbles
    };
  };
  form.reset();
  return JSON.stringify(seen);
})()
"#,
        )
        .expect("cross-frame moved form reset event realm should evaluate");

    assert_eq!(
        result,
        r#"{"sameConstructorRealm":true,"differentFromCallerRealm":true,"targetMatches":true,"currentTargetMatches":true,"cancelable":true,"bubbles":true}"#
    );
}

#[test]
fn option_constructor_default_selected_only_keeps_selectedness_false() {
    let mut vm = new_storage_test_vm("https://option-constructor-selected.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const option = new Option('Label', 'value', true);
  return [
    option.defaultSelected,
    option.selected,
    option.getAttribute('selected') !== null
  ].join(':');
})()
"#,
        )
        .expect("Option constructor selectedness probe should evaluate");

    assert_eq!(result, "true:false:true");
}
#[test]
fn legacy_element_constructors_parse_webidl_arguments() {
    let mut vm = new_storage_test_vm("https://legacy-element-constructors.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const img = new Image(4, 5);
  const audio = new Audio('clip.mp3');
  const selected = new Option('Label', 'value', true, true);
  return [
    img.width,
    img.height,
    audio.getAttribute('preload'),
    audio.getAttribute('src'),
    selected.defaultSelected,
    selected.selected,
    selected.getAttribute('selected') !== null
  ].join('|');
})()
"#,
        )
        .expect("legacy element constructors should parse WebIDL arguments");

    assert_eq!(result, "4|5|auto|clip.mp3|true|true|true");
}
#[test]
fn select_add_before_optgroup_inserts_as_select_child() {
    let mut vm = new_storage_test_vm("https://select-add-optgroup.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const select = document.createElement('select');
  const group = document.createElement('optgroup');
  group.label = 'group';
  const grouped = new Option('grouped', 'grouped');
  group.appendChild(grouped);
  select.appendChild(group);
  const inserted = new Option('inserted', 'inserted');
  select.add(inserted, group);
  return [
    inserted.parentNode === select,
    select.firstChild === inserted,
    inserted.nextSibling === group,
    group.firstChild === grouped
  ].join(':');
})()
"#,
        )
        .expect("select.add optgroup insertion probe should evaluate");

    assert_eq!(result, "true:true:true:true");
}
#[test]
fn detached_duplicate_signal_listener_does_not_leave_extra_abort_cleanup() {
    let mut vm = new_storage_test_vm("https://detached-duplicate-signal.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<div id="target"></div>', 'text/html');
  const target = doc.getElementById('target');
  const controller = new AbortController();
  let calls = 0;
  const listener = () => { calls++; };
  target.addEventListener('x', listener, { signal: controller.signal });
  target.addEventListener('x', listener, { signal: controller.signal });
  target.removeEventListener('x', listener);
  target.addEventListener('x', listener);
  controller.abort();
  target.dispatchEvent(new Event('x'));
  return String(calls);
})()
"#,
        )
        .expect("detached duplicate signal listener probe should evaluate");

    assert_eq!(result, "1");
}
#[test]
fn detached_stale_abort_cleanup_does_not_remove_readded_listener() {
    let mut vm = new_storage_test_vm("https://detached-stale-abort-cleanup.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<div id="target"></div>', 'text/html');
  const target = doc.getElementById('target');
  const controller = new AbortController();
  let calls = 0;
  const listener = () => { calls++; };
  target.addEventListener('x', listener, { signal: controller.signal });
  target.removeEventListener('x', listener);
  target.addEventListener('x', listener);
  controller.abort();
  target.dispatchEvent(new Event('x'));
  return String(calls);
})()
"#,
        )
        .expect("detached stale abort cleanup probe should evaluate");

    assert_eq!(result, "1");
}
#[test]
fn media_query_list_signal_abort_removes_registered_listener() {
    let mut vm = new_storage_test_vm("https://mql-signal-abort-cleanup.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = matchMedia('(min-width: 0px)');
  const controller = new AbortController();
  let calls = 0;
  const listener = () => { calls++; };
  target.addEventListener('change', listener, { signal: controller.signal });
  controller.abort();
  target.dispatchEvent(new Event('change'));
  return String(calls);
})()
"#,
        )
        .expect("MediaQueryList signal abort cleanup probe should evaluate");

    assert_eq!(result, "0");
}
#[test]
fn simple_event_target_stale_abort_cleanup_does_not_remove_readded_listener() {
    let mut vm = new_storage_test_vm("https://simple-stale-abort-cleanup.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = matchMedia('(min-width: 0px)');
  const controller = new AbortController();
  let calls = 0;
  const listener = () => { calls++; };
  target.addEventListener('change', listener, { signal: controller.signal });
  target.removeEventListener('change', listener);
  target.addEventListener('change', listener);
  controller.abort();
  target.dispatchEvent(new Event('change'));
  return String(calls);
})()
"#,
        )
        .expect("simple stale abort cleanup probe should evaluate");

    assert_eq!(result, "1");
}
#[test]
fn abort_signal_listener_methods_apply_webidl_boundaries() {
    let mut vm = new_storage_test_vm("https://abort-signal-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const controller = new AbortController();
  const signal = controller.signal;
  const out = [];
  function listener() { out.push('listener'); }
  signal.addEventListener({ toString() { out.push('type'); return 'abort'; } }, listener);
  signal.dispatchEvent(new Event('abort'));
  signal.removeEventListener({ toString() { out.push('remove'); return 'abort'; } }, listener);
  signal.dispatchEvent(new Event('abort'));

  const checks = [];
  function record(label, callback) {
    try {
      callback();
      checks.push(`${label}:no`);
    } catch (error) {
      checks.push(`${label}:${error.name}`);
    }
  }
  record('add-missing', () => signal.addEventListener());
  record('add-symbol', () => signal.addEventListener(Symbol(), listener));
  record('add-listener-missing', () => signal.addEventListener('abort'));
  record('remove-missing', () => signal.removeEventListener());
  record('dispatch-missing', () => signal.dispatchEvent());
  signal.addEventListener('abort', null);
  return `${out.join(',')}|${checks.join(',')}`;
})()
"#,
        )
        .expect("AbortSignal WebIDL boundary probe should evaluate");

    assert_eq!(
        result,
        "type,listener,remove|add-missing:TypeError,add-symbol:TypeError,add-listener-missing:TypeError,remove-missing:TypeError,dispatch-missing:TypeError"
    );
}

#[test]
fn abort_signal_throw_if_aborted_throws_the_exact_reason_value() {
    let mut vm = new_storage_test_vm("https://abort-signal-throw-reason.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const reasons = ["reason string", 42, null, { marker: "object reason" }];
  const results = reasons.map(reason => {
    const controller = new AbortController();
    controller.abort(reason);
    try {
      controller.signal.throwIfAborted();
      return "not-thrown";
    } catch (thrown) {
      return `${thrown === reason}:${typeof thrown}:${String(thrown)}`;
    }
  });
  const live = new AbortController();
  results.push(`live:${String(live.signal.throwIfAborted())}`);
  return results.join("|");
})()
"#,
        )
        .expect("AbortSignal exact throw reason probe should evaluate");

    assert_eq!(
        result,
        "true:string:reason string|true:number:42|true:object:null|true:object:[object Object]|live:undefined"
    );
}

#[test]
fn abort_signal_listeners_use_event_listener_callback_interface_semantics() {
    let mut vm = new_storage_test_vm("https://abort-signal-callback-interface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const controller = new AbortController();
  const signal = controller.signal;

  let callableCalls = 0;
  let callableThis = null;
  let callableWindowEvent = false;
  let forbiddenHandleEventGets = 0;
  function callable(event) {
    "use strict";
    callableCalls++;
    callableThis = this;
    callableWindowEvent = window.event === event;
  }
  Object.defineProperty(callable, "handleEvent", {
    get() {
      forbiddenHandleEventGets++;
      throw new Error("callable listeners must not resolve handleEvent");
    }
  });
  signal.addEventListener("abort", callable);
  signal.addEventListener("abort", callable, { once: true });
  controller.abort();
  signal.dispatchEvent(new Event("abort"));

  let operationGets = 0;
  let objectCalls = 0;
  let objectReceiver = false;
  let windowEventDuringOperationLookup = null;
  let operation = function(event) {
    objectCalls++;
    objectReceiver = this === objectListener;
  };
  const objectListener = {
    get handleEvent() {
      operationGets++;
      windowEventDuringOperationLookup = window.event && window.event.type;
      return operation;
    }
  };
  signal.addEventListener("object", objectListener);
  signal.dispatchEvent(new Event("object"));
  operation = function(event) {
    objectCalls++;
    objectReceiver &&= this === objectListener;
  };
  signal.dispatchEvent(new Event("object"));
  signal.removeEventListener("object", objectListener);
  signal.dispatchEvent(new Event("object"));

  let captureCalls = 0;
  const captureListener = () => captureCalls++;
  signal.addEventListener("capture", captureListener, false);
  signal.addEventListener("capture", captureListener, true);
  signal.removeEventListener("capture", captureListener, false);
  signal.dispatchEvent(new Event("capture"));

  let nestedOnceCalls = 0;
  signal.addEventListener("nested-once", () => {
    nestedOnceCalls++;
    signal.dispatchEvent(new Event("nested-once"));
  }, { once: true });
  signal.dispatchEvent(new Event("nested-once"));

  let selfRemoveCalls = 0;
  function selfRemovingListener() {
    selfRemoveCalls++;
    signal.removeEventListener("self-remove", selfRemovingListener);
  }
  signal.addEventListener("self-remove", selfRemovingListener);
  signal.dispatchEvent(new Event("self-remove"));
  signal.dispatchEvent(new Event("self-remove"));

  const mutationCalls = [];
  const removedBeforeTurn = () => mutationCalls.push("removed");
  signal.addEventListener("mutation", () => {
    mutationCalls.push("first");
    signal.removeEventListener("mutation", removedBeforeTurn);
  });
  signal.addEventListener("mutation", removedBeforeTurn);
  signal.dispatchEvent(new Event("mutation"));

  let passiveDefaultPrevented = null;
  signal.addEventListener("passive", event => {
    event.preventDefault();
    passiveDefaultPrevented = event.defaultPrevented;
  }, { passive: true });
  const passiveResult = signal.dispatchEvent(
    new Event("passive", { cancelable: true })
  );

  const reported = [];
  const onError = event => {
    reported.push(event.error && event.error.name);
    event.preventDefault();
  };
  window.addEventListener("error", onError);
  const throwingObject = {
    get handleEvent() {
      throw new RangeError("operation");
    }
  };
  signal.addEventListener("throwing", throwingObject);
  const throwingResult = signal.dispatchEvent(new Event("throwing"));

  const revocable = Proxy.revocable(() => {}, {});
  signal.addEventListener("proxy", revocable.proxy);
  revocable.revoke();
  const revokedResult = signal.dispatchEvent(new Event("proxy"));
  window.removeEventListener("error", onError);

  const stopped = new AbortController();
  let stoppedCalls = 0;
  stopped.signal.addEventListener("abort", event => {
    stoppedCalls++;
    event.stopImmediatePropagation();
  });
  stopped.signal.addEventListener("abort", () => stoppedCalls++);
  stopped.signal.onabort = () => stoppedCalls++;
  stopped.abort();

  return JSON.stringify({
    callableCalls,
    callableThisIsSignal: callableThis === signal,
    callableWindowEvent,
    forbiddenHandleEventGets,
    operationGets,
    objectCalls,
    objectReceiver,
    windowEventDuringOperationLookup,
    captureCalls,
    nestedOnceCalls,
    selfRemoveCalls,
    mutationCalls,
    passiveDefaultPrevented,
    passiveResult,
    throwingResult,
    revokedResult,
    reported,
    stoppedCalls
  });
})()
"#,
        )
        .expect("AbortSignal callback-interface semantics should evaluate");

    assert_eq!(
        result,
        r#"{"callableCalls":2,"callableThisIsSignal":true,"callableWindowEvent":true,"forbiddenHandleEventGets":0,"operationGets":2,"objectCalls":2,"objectReceiver":true,"windowEventDuringOperationLookup":"object","captureCalls":1,"nestedOnceCalls":1,"selfRemoveCalls":1,"mutationCalls":["first"],"passiveDefaultPrevented":false,"passiveResult":true,"throwingResult":true,"revokedResult":true,"reported":["RangeError","TypeError"],"stoppedCalls":1}"#
    );
}

#[test]
fn abort_signal_listener_uses_callback_relevant_realm_and_exact_window_lifetime() {
    let mut vm = new_parsed_test_vm(
        "https://abort-signal-callback-realm.test/",
        "<!doctype html><html><body></body></html>",
    );

    vm.eval(
        r#"
(() => {
  const iframe = document.createElement("iframe");
  iframe.srcdoc = "<!doctype html><html><body></body></html>";
  document.body.appendChild(iframe);
  globalThis.__abortListenerRealmFrame = iframe;
  return "ready";
})()
"#,
    )
    .expect("cross-Realm AbortSignal listener setup should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    let result = vm
        .eval(
            r#"
(() => {
  const iframe = globalThis.__abortListenerRealmFrame;
  const other = iframe.contentWindow;
  const controller = new AbortController();
  const signal = controller.signal;

  globalThis.__abortListenerCallFacts = [];
  const crossRealmCallable = other.Function(
    "event",
    `"use strict";
     parent.__abortListenerCallFacts = [
       this === parent.__abortListenerSignal,
       globalThis === parent.__abortListenerExpectedRealm,
       window.event === event,
       event.currentTarget === parent.__abortListenerSignal
     ];`
  );
  globalThis.__abortListenerSignal = signal;
  globalThis.__abortListenerExpectedRealm = other;
  signal.addEventListener("cross-realm", crossRealmCallable);
  signal.dispatchEvent(new Event("cross-realm"));

  let reported = null;
  const missingOperation = new other.Object();
  const onError = event => {
    reported = {
      relevantTypeError:
        event.error instanceof other.TypeError &&
        !(event.error instanceof TypeError),
      targetIsCallbackWindow: event.currentTarget === other
    };
    event.preventDefault();
  };
  other.addEventListener("error", onError);
  signal.addEventListener("missing", missingOperation);
  const missingResult = signal.dispatchEvent(new Event("missing"));
  other.removeEventListener("error", onError);

  globalThis.__retiredAbortListenerCalls = 0;
  const retiredCallback = other.Function(
    "parent.__retiredAbortListenerCalls++;"
  );
  signal.addEventListener("retired", retiredCallback);
  iframe.remove();
  const retiredResult = signal.dispatchEvent(new Event("retired"));

  return JSON.stringify({
    callFacts: globalThis.__abortListenerCallFacts,
    missingResult,
    reported,
    childDetached: iframe.contentWindow === null,
    retiredResult,
    retiredCalls: globalThis.__retiredAbortListenerCalls
  });
})()
"#,
        )
        .expect("cross-Realm AbortSignal listener invocation should evaluate");

    assert_eq!(
        result,
        r#"{"callFacts":[true,true,true,true],"missingResult":true,"reported":{"relevantTypeError":true,"targetIsCallbackWindow":true},"childDetached":true,"retiredResult":true,"retiredCalls":0}"#
    );
}

#[test]
fn abort_signal_internal_id_is_not_page_visible_or_forgeable() {
    let mut vm = new_storage_test_vm("https://abort-signal-private-brand.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const methodDescriptor = (prototype, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    return [
      name,
      typeof descriptor?.value,
      descriptor?.value?.name,
      descriptor?.value?.length,
      descriptor?.enumerable,
      descriptor?.writable,
      descriptor?.configurable
    ].join(":");
  };
  const accessorDescriptor = (prototype, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    return [
      name,
      typeof descriptor?.get,
      descriptor?.get?.name,
      descriptor?.get?.length,
      descriptor?.enumerable,
      typeof descriptor?.set,
      descriptor?.configurable
    ].join(":");
  };
  const controller = new AbortController();
  const signal = controller.signal;
  const staticAbortSignal = AbortSignal.abort("static-reason");
  const forged = { __lmAbortSignalId: signal.__lmAbortSignalId ?? 1 };
  const abortedGetter = Object.getOwnPropertyDescriptor(AbortSignal.prototype, "aborted").get;
  const probe = callback => {
    try {
      callback();
      return "ok";
    } catch (error) {
      return error && error.name;
    }
  };
  return JSON.stringify({
    hasVisibleSlot: "__lmAbortSignalId" in signal,
    ownNames: Object.getOwnPropertyNames(signal),
    signalMethods: [
      methodDescriptor(Object.getPrototypeOf(AbortSignal.prototype), "addEventListener"),
      methodDescriptor(Object.getPrototypeOf(AbortSignal.prototype), "removeEventListener"),
      methodDescriptor(Object.getPrototypeOf(AbortSignal.prototype), "dispatchEvent"),
      methodDescriptor(AbortSignal.prototype, "throwIfAborted")
    ],
    signalAccessors: [
      accessorDescriptor(AbortSignal.prototype, "aborted"),
      accessorDescriptor(AbortSignal.prototype, "reason"),
      accessorDescriptor(AbortSignal.prototype, "onabort")
    ],
    controllerMethods: [
      methodDescriptor(AbortController.prototype, "abort")
    ],
    controllerAccessors: [
      accessorDescriptor(AbortController.prototype, "signal")
    ],
    constructorMethods: [
      methodDescriptor(AbortSignal, "abort"),
      methodDescriptor(AbortSignal, "timeout"),
      methodDescriptor(AbortSignal, "any")
    ],
    staticAbortAborted: staticAbortSignal.aborted,
    staticAbortReason: staticAbortSignal.reason,
    anyForged: probe(() => AbortSignal.any([forged])),
    getterForged: probe(() => abortedGetter.call(forged))
  });
})()
"#,
        )
        .expect("AbortSignal private brand probe should evaluate");

    assert_eq!(
        result,
        r#"{"hasVisibleSlot":false,"ownNames":[],"signalMethods":["addEventListener:function:addEventListener:2:true:true:true","removeEventListener:function:removeEventListener:2:true:true:true","dispatchEvent:function:dispatchEvent:1:true:true:true","throwIfAborted:function:throwIfAborted:0:true:true:true"],"signalAccessors":["aborted:function:get aborted:0:true:undefined:true","reason:function:get reason:0:true:undefined:true","onabort:function:get onabort:0:true:function:true"],"controllerMethods":["abort:function:abort:0:true:true:true"],"controllerAccessors":["signal:function:get signal:0:true:undefined:true"],"constructorMethods":["abort:function:abort:0:true:true:true","timeout:function:timeout:1:true:true:true","any:function:any:1:true:true:true"],"staticAbortAborted":true,"staticAbortReason":"static-reason","anyForged":"TypeError","getterForged":"TypeError"}"#
    );
}

#[tokio::test]
async fn detached_form_post_submission_uses_request_body_not_query() {
    let loader = static_http_loader([]);
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://detached-form-post.test/page.html",
        r#"<iframe id="frame"></iframe>"#,
        &loader,
    );

    vm.eval(
        r#"
(() => {
  const frame = document.getElementById('frame');
  frame.srcdoc = '<body></body>';
  const doc = frame.contentDocument;
  const form = doc.createElement('form');
  form.setAttribute('method', 'post');
  form.setAttribute('action', 'https://detached-form-post.test/submit?existing=1');
  const input = doc.createElement('input');
  input.name = 'a b';
  input.value = 'c+d';
  form.appendChild(input);
  doc.body.appendChild(form);
  form.submit();
})()
"#,
    )
    .expect("detached POST form submit should evaluate");

    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    let handle = vm
        ._context_host
        .borrow()
        .child_browsing_context_handle_by_index(0)
        .expect("test iframe should have a child browsing context");
    let pending = vm
        ._context_host
        .borrow()
        .child_browsing_context_pending_live_navigation_for_test(handle)
        .expect("POST form submit should queue a pending child navigation");
    let crate::native_bridge::ChildBrowsingContextBootstrap::Request(request) = pending else {
        panic!("POST form submit should use request navigation, got {pending:?}");
    };

    assert_eq!(
        request.url.as_str(),
        "https://detached-form-post.test/submit?existing=1"
    );
    assert_eq!(request.method, "POST");
    assert_eq!(request.body.as_deref(), Some(&b"a+b=c%2Bd"[..]));
    assert_eq!(
        request.request_headers,
        vec![(
            "Content-Type".to_owned(),
            "application/x-www-form-urlencoded".to_owned()
        )]
    );
}

#[tokio::test]
async fn top_level_form_post_submission_queues_navigation_request() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://top-level-form-post.test/page.html");

    vm.eval(
        r#"
(() => {
  const form = document.createElement('form');
  form.method = 'post';
  form.action = '/submit?existing=1';
  const input = document.createElement('input');
  input.name = 'a b';
  input.value = 'c+d';
  form.appendChild(input);
  (document.body || document.documentElement || document).appendChild(form);
  form.submit();
})()
"#,
    )
    .expect("top-level POST form submit should evaluate");

    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("top-level POST form submit should queue a pending navigation request");
    assert_eq!(
        pending.url.as_str(),
        "https://top-level-form-post.test/submit?existing=1"
    );
    assert_eq!(pending.request_method, "POST");
    assert_eq!(pending.request_body.as_deref(), Some(&b"a+b=c%2Bd"[..]));
    assert_eq!(
        pending.request_headers,
        vec![(
            "Content-Type".to_owned(),
            "application/x-www-form-urlencoded".to_owned()
        )]
    );
}

#[tokio::test]
async fn prevented_top_level_form_post_does_not_queue_navigation_request() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://prevented-form-post.test/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const form = document.createElement('form');
  form.method = 'post';
  form.action = '/submit';
  const input = document.createElement('input');
  input.name = 'token';
  input.value = 'secret';
  form.appendChild(input);
  (document.body || document.documentElement || document).appendChild(form);
  navigation.onnavigate = event => {
    event.preventDefault();
  };
  form.submit();
  return 'prevented';
})()
"#,
        )
        .expect("prevented top-level POST form submit should evaluate");

    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    assert_eq!(result, "prevented");
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "a canceled navigate event must not leak the POST body into a pending navigation"
    );
}

#[tokio::test]
async fn detached_form_submission_uses_document_encoding_for_urlencoded_body() {
    let loader = static_http_loader([]);
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://detached-form-gbk-post.test/page.html",
        r#"<iframe id="frame"></iframe>"#,
        &loader,
    );
    vm.document_runtime.set_document_character_set("GBK");

    vm.eval(
        r#"
(() => {
  const frame = document.getElementById('frame');
  frame.srcdoc = '<body></body>';
  const doc = frame.contentDocument;
  const form = doc.createElement('form');
  form.setAttribute('method', 'post');
  form.setAttribute('action', 'https://detached-form-gbk-post.test/submit');

  const charset = doc.createElement('input');
  charset.name = '_charset_';
  form.appendChild(charset);

  const upperCharset = doc.createElement('input');
  upperCharset.name = '_CHARSET_';
  upperCharset.value = 'literal';
  form.appendChild(upperCharset);

  const input = doc.createElement('input');
  input.name = 'q';
  input.value = '家居';
  form.appendChild(input);

  doc.body.appendChild(form);
  form.submit();
})()
"#,
    )
    .expect("detached GBK POST form submit should evaluate");

    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    let handle = vm
        ._context_host
        .borrow()
        .child_browsing_context_handle_by_index(0)
        .expect("test iframe should have a child browsing context");
    let pending = vm
        ._context_host
        .borrow()
        .child_browsing_context_pending_live_navigation_for_test(handle)
        .expect("POST form submit should queue a pending child navigation");
    let crate::native_bridge::ChildBrowsingContextBootstrap::Request(request) = pending else {
        panic!("POST form submit should use request navigation, got {pending:?}");
    };

    assert_eq!(
        request.body.as_deref(),
        Some(&b"_charset_=GBK&_CHARSET_=GBK&q=%BC%D2%BE%D3"[..])
    );
}
#[tokio::test]
async fn form_submission_uses_the_current_unqualified_accept_charset() {
    let loader = static_http_loader([]);
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://form-charset.test/form",
        r#"<!doctype html><form action="/target"><input type="hidden" name="_charset_"><input name="word" value="café"></form>"#,
        &loader,
    );
    vm.eval(
        r#"
        const form = document.querySelector('form');
        form.setAttributeNS('urn:other','accept-charset','utf-8');
        form.setAttributeNS(null, 'accept-charset', 'utf-8');
        form.setAttributeNS(null, 'accept-charset', 'iso-8859-1');
        form.submit();
    "#,
    )
    .unwrap();
    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );
    let pending = vm.take_pending_location_navigation_with_seed().unwrap();
    assert_eq!(
        pending.url.as_str(),
        "https://form-charset.test/target?_charset_=windows-1252&word=caf%E9"
    );
}

#[tokio::test]
async fn form_submission_rewrites_charset_control_from_accept_charset() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://form-charset-submit.test/page.html");

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const host = document.body;
  const frame = document.createElement('iframe');
  frame.name = 'target';
  host.appendChild(frame);

  const form = document.createElement('form');
  form.action = '/common/blank.html';
  form.target = 'target';
  form.setAttribute('accept-charset', 'iso-8859-1');

  const input = document.createElement('input');
  input.type = 'hidden';
  input.name = '_charset_';
  form.appendChild(input);

  const upperInput = document.createElement('input');
  upperInput.type = 'hidden';
  upperInput.name = '_CHARSET_';
  upperInput.value = 'literal';
  form.appendChild(upperInput);

  host.appendChild(form);
  form.submit();
})()
"#,
    )
    .expect("charset form submission should evaluate");

    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    let handle = vm
        ._context_host
        .borrow()
        .child_browsing_context_handle_by_index(0)
        .expect("test iframe should have a child browsing context");
    let pending = vm
        ._context_host
        .borrow()
        .child_browsing_context_pending_live_navigation_for_test(handle)
        .expect("form submit should queue a pending child navigation");
    let crate::native_bridge::ChildBrowsingContextBootstrap::Url(url) = pending else {
        panic!("GET form submit should use URL navigation, got {pending:?}");
    };

    assert_eq!(
        url.as_str(),
        "https://form-charset-submit.test/common/blank.html?_charset_=windows-1252&_CHARSET_=windows-1252"
    );

    let form_data_value = vm
        .eval(
            r#"
(() => {
  const form = document.querySelector('form');
  return new FormData(form).get('_charset_');
})()
"#,
        )
        .expect("FormData charset value should evaluate");
    assert_eq!(form_data_value, "UTF-8");

    let upper_form_data_value = vm
        .eval(
            r#"
(() => {
  const form = document.querySelector('form');
  return new FormData(form).get('_CHARSET_');
})()
"#,
        )
        .expect("FormData uppercase charset value should evaluate");
    assert_eq!(upper_form_data_value, "UTF-8");
}
#[tokio::test]
async fn form_get_submission_uses_document_encoding_for_query() {
    let mut vm = new_storage_page_task_executor_test_vm("https://form-gbk-submit.test/page.html");
    vm.document_runtime.set_document_character_set("GBK");

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const frame = document.createElement('iframe');
  frame.name = 'target';
  document.body.appendChild(frame);

  const form = document.createElement('form');
  form.action = '/search';
  form.target = 'target';

  const charset = document.createElement('input');
  charset.type = 'hidden';
  charset.name = '_charset_';
  form.appendChild(charset);

  const input = document.createElement('input');
  input.name = 'q';
  input.value = '家居';
  form.appendChild(input);

  document.body.appendChild(form);
  form.submit();
})()
"#,
    )
    .expect("GBK GET form submission should evaluate");

    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    let handle = vm
        ._context_host
        .borrow()
        .child_browsing_context_handle_by_index(0)
        .expect("test iframe should have a child browsing context");
    let pending = vm
        ._context_host
        .borrow()
        .child_browsing_context_pending_live_navigation_for_test(handle)
        .expect("GET form submit should queue a pending child navigation");
    let crate::native_bridge::ChildBrowsingContextBootstrap::Url(url) = pending else {
        panic!("GET form submit should use URL navigation, got {pending:?}");
    };

    assert_eq!(
        url.as_str(),
        "https://form-gbk-submit.test/search?_charset_=GBK&q=%BC%D2%BE%D3"
    );
}
#[tokio::test]
async fn form_post_submission_uses_document_encoding_for_urlencoded_body() {
    let mut vm = new_storage_page_task_executor_test_vm("https://form-gbk-post.test/page.html");
    vm.document_runtime.set_document_character_set("GBK");

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const frame = document.createElement('iframe');
  frame.name = 'target';
  document.body.appendChild(frame);

  const form = document.createElement('form');
  form.method = 'post';
  form.action = '/submit';
  form.target = 'target';

  const input = document.createElement('input');
  input.name = 'q';
  input.value = '家居';
  form.appendChild(input);

  document.body.appendChild(form);
  form.submit();
})()
"#,
    )
    .expect("GBK POST form submission should evaluate");

    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    let handle = vm
        ._context_host
        .borrow()
        .child_browsing_context_handle_by_index(0)
        .expect("test iframe should have a child browsing context");
    let pending = vm
        ._context_host
        .borrow()
        .child_browsing_context_pending_live_navigation_for_test(handle)
        .expect("POST form submit should queue a pending child navigation");
    let crate::native_bridge::ChildBrowsingContextBootstrap::Request(request) = pending else {
        panic!("POST form submit should use request navigation, got {pending:?}");
    };

    assert_eq!(request.url.as_str(), "https://form-gbk-post.test/submit");
    assert_eq!(request.method, "POST");
    assert_eq!(request.body.as_deref(), Some(&b"q=%BC%D2%BE%D3"[..]));
}
#[tokio::test]
async fn iso_2022_jp_get_form_data_url_target_posts_stateful_values() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://iso2022-form-target.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  globalThis.__iso2022FormMessages = [];
  globalThis.__iso2022FormLoads = [];
  addEventListener('message', event => __iso2022FormMessages.push(event.data));

  const target = document.createElement('iframe');
  target.name = 'target';
  target.onload = () => __iso2022FormLoads.push('load');
  document.body.appendChild(target);

  const form = document.createElement('form');
  form.acceptCharset = 'iso-2022-jp';
  const body = `<body onload="parent.postMessage({
    utf16: document.body.innerText.split('=').pop(),
    iso2022jp: unescape(location.href.split('=').pop())
  }, '*')"><plaintext>`;
  form.action = 'data:text/html;charset=iso-2022-jp,' + escape(body);
  form.target = target.name;

  const input = document.createElement('input');
  input.name = 'utf16';
  input.value = 'ABC~¤•★星🌟星★•¤~XYZ';
  form.appendChild(input);

  document.body.appendChild(form);
  form.submit();
  return 'queued';
})()
"#,
    )
    .expect("ISO-2022-JP data URL form submission should queue");
    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    let handle = vm
        ._context_host
        .borrow()
        .child_browsing_context_handle_by_index(0)
        .expect("target iframe should have a child browsing context");
    let pending = vm
        ._context_host
        .borrow()
        .child_browsing_context_pending_live_navigation_for_test(handle)
        .expect("form submit should queue target navigation");
    let crate::native_bridge::ChildBrowsingContextBootstrap::Url(url) = pending else {
        panic!("GET form submit should use URL navigation, got {pending:?}");
    };
    assert!(
        url.as_str()
            .starts_with("data:text/html;charset=iso-2022-jp,"),
        "unexpected form target URL: {url}"
    );

    vm.drain_ready_child_frame_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("form target setup should use only child selected tasks");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(globalThis.__iso2022FormMessages.length) + ':' + String(globalThis.__iso2022FormLoads.length)",
        "1:2",
        "form target message work should advance",
    )
    .await;

    let result = vm
        .eval("JSON.stringify({loads: globalThis.__iso2022FormLoads, messages: globalThis.__iso2022FormMessages})")
        .expect("ISO-2022-JP form target messages should evaluate");
    assert_eq!(
        result,
        "{\"loads\":[\"load\",\"load\"],\"messages\":[{\"utf16\":\"ABC~&#164;&#8226;★星&#127775;星★&#8226;&#164;~XYZ\",\"iso2022jp\":\"ABC~&#164;&#8226;\\u001b$B!z@1\\u001b(B&#127775;\\u001b$B@1!z\\u001b(B&#8226;&#164;~XYZ\"}]}"
    );
}
#[test]
fn url_like_href_resolution_uses_document_encoding_for_query() {
    let mut vm = new_storage_test_vm("https://href-gbk.test/page.html");
    vm.document_runtime.set_document_character_set("GBK");

    let result = vm
        .eval(
            r#"
(() => {
  const anchor = document.createElement('a');
  anchor.href = '/search?q=家居';
  return anchor.href;
})()
"#,
        )
        .expect("GBK href resolution should evaluate");

    assert_eq!(result, "https://href-gbk.test/search?q=%BC%D2%BE%D3");
}
#[test]
fn url_like_href_resolution_does_not_legacy_encode_fragment_question_mark() {
    let mut vm = new_storage_test_vm("https://href-fragment-gbk.test/page.html");
    vm.document_runtime.set_document_character_set("GBK");

    let result = vm
        .eval(
            r#"
(() => {
  const anchor = document.createElement('a');
  anchor.href = '/search#frag?q=家居';
  return anchor.href;
})()
"#,
        )
        .expect("GBK href fragment resolution should evaluate");

    assert_eq!(
        result,
        "https://href-fragment-gbk.test/search#frag?q=%E5%AE%B6%E5%B1%85"
    );
}

#[tokio::test]
async fn form_submission_returns_while_constructing_entry_list() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://form-entry-list-reentrant.test/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;
  const form = document.createElement('form');
  form.action = '/submitted';
  form.innerHTML = '<input name=n value=v>';
  parent.appendChild(form);

  const outcomes = [];
  let submitEvents = 0;
  form.addEventListener('submit', event => {
    submitEvents++;
    event.preventDefault();
  });
  form.addEventListener('formdata', () => {
    for (const submit of [
      () => form.submit(),
      () => form.requestSubmit()
    ]) {
      try {
        submit();
        outcomes.push('returned');
      } catch (error) {
        outcomes.push(`threw:${error.name}`);
      }
    }
  });

  form.submit();
  return JSON.stringify({ outcomes, submitEvents });
})()
"#,
        )
        .expect("form submission entry-list reentrancy probe should evaluate");

    assert_eq!(
        result,
        r#"{"outcomes":["returned","returned"],"submitEvents":0}"#
    );
    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        vm.take_pending_location_navigation_with_seed()
            .expect("outer form submission should still queue navigation")
            .url
            .as_str(),
        "https://form-entry-list-reentrant.test/submitted?n=v"
    );
}

#[test]
fn form_submission_aborts_when_formdata_listener_disconnects_form() {
    let mut vm = new_storage_test_vm("https://form-disconnected-after-entry-list.test/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;
  const form = document.createElement('form');
  form.action = '/submitted';
  form.innerHTML = '<input name=n value=v>';
  parent.appendChild(form);
  form.addEventListener('formdata', () => form.remove());
  form.submit();
  return String(form.isConnected);
})()
"#,
        )
        .expect("formdata disconnect submission probe should evaluate");

    assert_eq!(result, "false");
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "a form disconnected while constructing its entry list must not navigate"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn formdata_event_appended_entries_are_submitted_to_named_iframe() {
    let server = StaticHttpServer::spawn(1).await;
    let base_url = server.base_url();
    let page_url = base_url.join("page.html").expect("formdata page URL");
    let expected_url = base_url
        .join("common/blank.html?n1=v1&h1=vh1")
        .expect("formdata target URL");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(page_url.as_str(), &loader);

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const host = document.body;
  globalThis.__formdataSubmitLoads = [];
  const frameName = 'target';
  host.insertAdjacentHTML(
    'afterbegin',
    '<iframe name="' + frameName + '"></iframe>' +
      '<form action="/common/blank.html" target="' + frameName + '">' +
      '<input name=n1 value=v1>' +
      '</form>');
  const form = document.getElementsByName(frameName)[0].nextSibling;
  form.addEventListener('formdata', event => {
    event.formData.append('h1', 'vh1');
  });
  const iframe = form.previousSibling;
  iframe.onload = () => {
    __formdataSubmitLoads.push(iframe.contentWindow.location.href);
  };
  form.submit();
})()
"#,
    )
    .expect("formdata submit setup should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__formdataSubmitLoads.join('|')",
        expected_url.as_str(),
        "formdata target navigation should complete",
    )
    .await;

    assert_eq!(
        vm.eval("__formdataSubmitLoads.join('|')")
            .expect("formdata submit load log should evaluate"),
        expected_url.as_str()
    );
    assert_eq!(
        server.finish_targets().await,
        vec!["/common/blank.html?n1=v1&h1=vh1"]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn child_click_uses_pre_dispatch_button_activation_target_after_dom_removal() {
    let server = StaticHttpServer::spawn(1).await;
    let base_url = server.base_url();
    let page_url = base_url
        .join("path/index.html")
        .expect("button child-submit page URL");
    let expected_url = base_url
        .join("path/does_not_exist.html?")
        .expect("button child-submit target URL");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(page_url.as_str(), &loader);

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  document.body.innerHTML =
    '<iframe name="frame1" id="frame1"></iframe>' +
    '<form id="form1" target="frame1" action="does_not_exist.html">' +
      '<button id="submitbutton" type="submit">' +
        '<span id="outerchild"><span id="innerchild">submit</span></span>' +
      '</button>' +
    '</form>';
  const frame1 = document.getElementById('frame1');
  globalThis.__buttonChildSubmitLoads = [];
  frame1.addEventListener('load', () => {
    __buttonChildSubmitLoads.push(frame1.contentWindow.location.href);
  });
  document.getElementById('submitbutton').addEventListener('click', () => {
    document.getElementById('outerchild').remove();
    document.getElementById('form1').submit();
  });
  document.getElementById('innerchild').click();
})()
"#,
    )
    .expect("button child click submit setup should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__buttonChildSubmitLoads.join('|')",
        expected_url.as_str(),
        "button child-submit navigation should complete",
    )
    .await;

    assert_eq!(
        vm.eval("__buttonChildSubmitLoads.join('|')")
            .expect("button child submit load log should evaluate"),
        expected_url.as_str()
    );
    assert_eq!(
        server.finish_targets().await,
        vec!["/path/does_not_exist.html?"]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn submit_button_click_supersedes_programmatic_submit_after_target_change() {
    let server = StaticHttpServer::spawn(1).await;
    let base_url = server.base_url();
    let page_url = base_url
        .join("path/index.html")
        .expect("button double-submit page URL");
    let expected_url = base_url
        .join("path/does_not_exist.html?navigated=1")
        .expect("button double-submit target URL");
    let expected_log = format!("frame2:{expected_url}");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(page_url.as_str(), &loader);

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  document.body.innerHTML =
    '<iframe name="frame1" id="frame1"></iframe>' +
    '<iframe name="frame2" id="frame2"></iframe>' +
    '<form id="form1" target="frame1" action="does_not_exist.html">' +
      '<input type="hidden" name="navigated" value="1">' +
      '<button id="submitbutton" type="submit">submit</button>' +
    '</form>';
  globalThis.__doubleSubmitLoads = [];
  const frame1 = document.getElementById('frame1');
  const frame2 = document.getElementById('frame2');
  frame1.onload = () => {
    __doubleSubmitLoads.push('frame1:' + frame1.contentWindow.location.href);
  };
  frame2.onload = () => {
    __doubleSubmitLoads.push('frame2:' + frame2.contentWindow.location.href);
  };
  const form = document.getElementById('form1');
  form.addEventListener('click', () => {
    form.submit();
    form.target = 'frame2';
  });
  document.getElementById('submitbutton').click();
})()
"#,
    )
    .expect("button double-submit setup should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__doubleSubmitLoads.join('|')",
        &expected_log,
        "button double-submit navigation should complete",
    )
    .await;

    assert_eq!(
        vm.eval("__doubleSubmitLoads.join('|')")
            .expect("button double-submit load log should evaluate"),
        expected_log
    );
    assert_eq!(
        server.finish_targets().await,
        vec!["/path/does_not_exist.html?navigated=1"]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn distinct_forms_keep_distinct_pending_child_target_submissions() {
    let server = StaticHttpServer::spawn(2).await;
    let base_url = server.base_url();
    let page_url = base_url
        .join("path/index.html")
        .expect("parallel form-submit page URL");
    let first_url = base_url
        .join("path/first.html?first=1")
        .expect("first form-submit target URL");
    let second_url = base_url
        .join("path/second.html?second=2")
        .expect("second form-submit target URL");
    let expected_log = format!("frame1:{first_url}|frame2:{second_url}");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(page_url.as_str(), &loader);

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  document.body.innerHTML =
    '<iframe name="frame1" id="frame1"></iframe>' +
    '<iframe name="frame2" id="frame2"></iframe>' +
    '<form id="form1" target="frame1" action="first.html">' +
      '<input name="first" value="1">' +
    '</form>' +
    '<form id="form2" target="frame2" action="second.html">' +
      '<input name="second" value="2">' +
    '</form>';
  globalThis.__parallelFormLoads = [];
  const frame1 = document.getElementById('frame1');
  const frame2 = document.getElementById('frame2');
  frame1.onload = () => {
    __parallelFormLoads.push('frame1:' + frame1.contentWindow.location.href);
  };
  frame2.onload = () => {
    __parallelFormLoads.push('frame2:' + frame2.contentWindow.location.href);
  };
  document.getElementById('form1').submit();
  document.getElementById('form2').submit();
})()
"#,
    )
    .expect("parallel form submit setup should evaluate");

    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "__parallelFormLoads.slice().sort().join('|')",
        &expected_log,
        "parallel form submissions should complete",
    )
    .await;

    assert_eq!(
        vm.eval("__parallelFormLoads.slice().sort().join('|')")
            .expect("parallel form submit load log should evaluate"),
        expected_log
    );
    let mut request_targets = server.finish_targets().await;
    request_targets.sort();
    assert_eq!(
        request_targets,
        vec!["/path/first.html?first=1", "/path/second.html?second=2"]
    );
}

#[tokio::test(flavor = "current_thread")]
async fn programmatic_form_submit_keeps_successive_distinct_child_targets() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind multi-target form server");
    let address = listener
        .local_addr()
        .expect("multi-target form server address");
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..3 {
            let (mut stream, _) = listener
                .accept()
                .await
                .expect("accept multi-target form request");
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream
                    .read(&mut chunk)
                    .await
                    .expect("read multi-target form request");
                assert_ne!(read, 0, "multi-target form request closed early");
                request.extend_from_slice(&chunk[..read]);
            }
            let request_line = String::from_utf8_lossy(&request)
                .lines()
                .next()
                .expect("multi-target form request line")
                .to_owned();
            requests.push(request_line);
            let body = "<!doctype html><title>target</title>";
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .expect("write multi-target form response");
        }
        requests
    });

    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let document_url = format!("http://{address}/path/index.html");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(&document_url, &loader);

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  document.body.innerHTML =
    '<iframe name="frame1" id="frame1"></iframe>' +
    '<iframe name="frame2" id="frame2"></iframe>' +
    '<iframe name="frame3" id="frame3"></iframe>' +
    '<form id="form1" action="formaction.html"></form>';
  globalThis.__multiTargetFormLoads = [];
  for (const id of ['frame1', 'frame2', 'frame3']) {
    const frame = document.getElementById(id);
    frame.onload = () => {
      __multiTargetFormLoads.push(id + ':' + frame.contentWindow.location.href);
    };
  }
  const form = document.getElementById('form1');
  form.target = 'frame1';
  form.submit();
  form.target = 'frame2';
  form.submit();
  form.target = 'frame3';
  form.submit();
})()
"#,
    )
    .expect("multi-target form submit setup should evaluate");

    vm.drain_ready_child_frame_task_executor_turns_for_setup(&loader, 128)
        .await
        .expect("form target setup should use only child selected tasks");
    let expected = ["frame1", "frame2", "frame3"]
        .map(|frame| format!("{frame}:http://{address}/path/formaction.html?"))
        .join("|");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "globalThis.__multiTargetFormLoads.slice().sort().join('|')",
        &expected,
        "all distinct form targets should complete through the wait driver",
    )
    .await;

    assert_eq!(
        vm.eval("__multiTargetFormLoads.slice().sort().join('|')")
            .expect("multi-target form submit load log should evaluate"),
        expected
    );
    let requests = server
        .await
        .expect("multi-target form server should finish");
    assert_eq!(requests.len(), 3);
    assert!(
        requests
            .iter()
            .all(|request| request == "GET /path/formaction.html? HTTP/1.1"),
        "unexpected multi-target form requests: {requests:?}"
    );
}

#[test]
fn submit_event_constructor_surface() {
    let mut vm = new_storage_test_vm("https://submit-event-constructor.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const button = document.createElement('button');
  button.type = 'submit';
  const first = new SubmitEvent('submit');
  const second = new SubmitEvent('submit', {
    bubbles: true,
    cancelable: true,
    submitter: button
  });
  const desc = Object.getOwnPropertyDescriptor(SubmitEvent.prototype, 'submitter');
  let creationError;
  try { document.createEvent('SubmitEvent'); } catch (error) { creationError = error; }
  return [
    typeof SubmitEvent,
    SubmitEvent.length,
    SubmitEvent.prototype.constructor === SubmitEvent,
    first instanceof SubmitEvent,
    first instanceof Event,
    first.type,
    first.bubbles,
    first.cancelable,
    first.submitter === null,
    second.bubbles,
    second.cancelable,
    second.submitter === button,
    Object.prototype.toString.call(second),
    typeof desc.get,
    desc.set === undefined,
    creationError instanceof DOMException,
    creationError.name === 'NotSupportedError'
  ].join('|');
})()
"#,
        )
        .expect("SubmitEvent constructor surface should evaluate");

    assert_eq!(
        result,
        "function|1|true|true|true|submit|false|false|true|true|true|true|[object SubmitEvent]|function|true|true|true"
    );
}
#[test]
fn live_form_request_submit_dispatches_submit_event_with_submitter() {
    let mut vm = new_storage_html_test_vm("https://submit-event-requestsubmit.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;
  const withSubmitter = document.createElement('form');
  const button = document.createElement('button');
  button.type = 'submit';
  withSubmitter.appendChild(button);
  parent.appendChild(withSubmitter);

  const withoutSubmitter = document.createElement('form');
  parent.appendChild(withoutSubmitter);

  const out = [];
  withSubmitter.addEventListener('submit', (event) => {
    out.push([
      event instanceof SubmitEvent,
      event instanceof Event,
      event.type,
      event.bubbles,
      event.cancelable,
      event.submitter === button
    ].join(':'));
    event.preventDefault();
  }, { once: true });
  withoutSubmitter.addEventListener('submit', (event) => {
    out.push([
      event instanceof SubmitEvent,
      event.submitter === null,
      event.target === withoutSubmitter
    ].join(':'));
    event.preventDefault();
  }, { once: true });

  withSubmitter.requestSubmit(button);
  withoutSubmitter.requestSubmit();
  return out.join('|');
})()
"#,
        )
        .expect("requestSubmit should dispatch SubmitEvent with the active submitter");

    assert_eq!(result, "true:true:submit:true:true:true|true:true:true");
}

#[test]
fn eof_unclosed_form_control_dispatches_error_after_validation_before_submit() {
    let mut vm = new_storage_test_vm("https://dangling-markup-form.test/");

    vm.eval(
        r#"
(() => {
  const parent = document.body || document.documentElement || document;
  const form = document.createElement('form');
  form.id = 'dangling-form';
  const required = document.createElement('input');
  required.required = true;
  const select = document.createElement('select');
  select.id = 'unclosed-select';
  form.append(required, select);
  parent.appendChild(form);

  globalThis.__danglingFormEvents = [];
  form.addEventListener('error', event => {
    __danglingFormEvents.push([
      event.type,
      event.target === form,
      event.bubbles,
      event.cancelable
    ].join(':'));
  });
  required.addEventListener('invalid', () => __danglingFormEvents.push('invalid'));
  form.addEventListener('submit', () => __danglingFormEvents.push('submit'));
})()
"#,
    )
    .expect("dangling-markup form setup should evaluate");

    let select = vm
        .document_runtime
        .dom_host()
        .element_handle_by_id("unclosed-select")
        .expect("select should exist");
    assert!(
        vm.document_runtime
            .dom_host_mut()
            .set_blocks_form_submission(select, true),
        "parser EOF state should be recorded on the select"
    );

    let result = vm
        .eval(
            r#"
const form = document.getElementById('dangling-form');
form.requestSubmit();
form.querySelector('input').value = 'valid';
form.requestSubmit();
JSON.stringify(__danglingFormEvents)
"#,
        )
        .expect("blocked form submission should evaluate");

    assert_eq!(result, r#"["invalid","error:true:false:false"]"#);
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "blocked form submission must not queue navigation"
    );
}

#[test]
fn unclosed_form_control_at_eof_preserves_validation_and_direct_submission() {
    for (method, expected) in [("requestSubmit", "invalid"), ("submit", "formdata")] {
        let mut vm = new_parsed_test_vm(
            "https://form-control-at-eof.test/",
            "<!doctype html><body><form><input required><select>",
        );
        let result = vm
            .eval(&format!(
                r#"(() => {{
                    const form = document.forms[0];
                    const events = [];
                    for (const type of ['invalid', 'submit', 'error', 'formdata']) {{
                        form.addEventListener(type, event => events.push(event.type), true);
                    }}
                    form.{method}();
                    return events.join('|');
                }})()"#
            ))
            .unwrap();
        assert_eq!(result, expected, "{method}");
    }
}

#[test]
fn request_submit_checks_validation_flags_on_the_actual_submitter() {
    let mut vm = new_parsed_test_vm("https://elements.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r###"
    (() => {

        const form = document.createElement("form");
        const required = document.createElement("input");
        required.required = true;
        const button = document.createElement("button");
        const input = document.createElement("input");
        input.type = "submit";
        form.append(required, button, input);
        document.body.append(form);
        const log = [];
        required.oninvalid = () => log.push("invalid");
        form.onsubmit = event => {
            event.preventDefault();
            log.push(event.submitter === button ? "button" : "input");
        };
        button.setAttributeNS("urn:test", "formnovalidate", "");
        form.requestSubmit(button);
        input.setAttribute("formnovalidate", "false");
        form.requestSubmit(input);
        form.requestSubmit(button);
        button.formNoValidate = true;
        form.requestSubmit(button);
        input.formNoValidate = false;
        form.noValidate = true;
        form.requestSubmit(input);
        return log.join() === "invalid,input,invalid,button,input" ? "ok" : log.join();
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn live_form_request_submit_parses_webidl_submitter_argument() {
    let mut vm = new_storage_test_vm("https://request-submit-webidl.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;
  const form = document.createElement('form');
  const button = document.createElement('button');
  button.type = 'submit';
  const text = document.createElement('input');
  text.type = 'text';
  form.appendChild(button);
  form.appendChild(text);
  parent.appendChild(form);

  const events = [];
  form.addEventListener('submit', event => {
    events.push(event.submitter === button ? 'button' : event.submitter === null ? 'null' : 'other');
    event.preventDefault();
  });

  const probe = callback => {
    try {
      const value = callback();
      return value === undefined ? 'undefined' : String(value);
    } catch (error) {
      return `throw:${error && error.name}`;
    }
  };

  return [
    probe(() => form.requestSubmit()),
    probe(() => form.requestSubmit(undefined)),
    probe(() => form.requestSubmit(null)),
    events.join(','),
    probe(() => form.requestSubmit(button)),
    events.join(','),
    probe(() => form.requestSubmit(Symbol('submitter'))),
    probe(() => form.requestSubmit(text))
  ].join('|');
})()
"#,
        )
        .expect("requestSubmit WebIDL submitter probe should run");

    assert_eq!(
        result,
        "undefined|undefined|undefined|null,null,null|undefined|null,null,null,button|throw:TypeError|throw:TypeError"
    );
}

#[test]
fn live_form_request_submit_does_not_reenter_submission() {
    let mut vm = new_storage_test_vm("https://request-submit-reentrant.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;

  function run(start, reenter) {
    const form = document.createElement('form');
    const submitter = document.createElement('input');
    submitter.type = 'submit';
    form.appendChild(submitter);
    parent.appendChild(form);

    let submitCounter = 0;
    form.addEventListener('submit', event => {
      submitCounter++;
      if (submitCounter < 10) {
        if (reenter === 'requestSubmit') {
          form.requestSubmit();
        } else {
          submitter.click();
        }
      }
      event.preventDefault();
    });

    if (start === 'requestSubmit') {
      form.requestSubmit();
    } else {
      submitter.click();
    }
    form.remove();
    return String(submitCounter);
  }

  return [
    run('requestSubmit', 'requestSubmit'),
    run('requestSubmit', 'click'),
    run('click', 'requestSubmit')
  ].join('|');
})()
"#,
        )
        .expect("requestSubmit should not reenter form submission");

    assert_eq!(result, "1|1|1");
}

#[test]
fn live_form_request_submit_does_not_reenter_interactive_validation() {
    let mut vm = new_storage_test_vm("https://request-submit-validation-reentrant.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;

  function run(start, reenter) {
    const form = document.createElement('form');
    const submitter = document.createElement('input');
    submitter.type = 'submit';
    const required = document.createElement('input');
    required.required = true;
    form.appendChild(submitter);
    form.appendChild(required);
    parent.appendChild(form);

    let invalidCounter = 0;
    required.addEventListener('invalid', () => {
      invalidCounter++;
      if (invalidCounter < 10) {
        if (reenter === 'requestSubmit') {
          form.requestSubmit();
        } else {
          submitter.click();
        }
      }
    });

    if (start === 'requestSubmit') {
      form.requestSubmit();
    } else {
      submitter.click();
    }
    form.remove();
    return String(invalidCounter);
  }

  return [
    run('requestSubmit', 'requestSubmit'),
    run('requestSubmit', 'click'),
    run('click', 'requestSubmit')
  ].join('|');
})()
"#,
        )
        .expect("requestSubmit should not reenter interactive validation");

    assert_eq!(result, "1|1|1");
}

#[test]
fn live_form_request_submit_ignores_disconnected_form() {
    let mut vm = new_storage_test_vm("https://request-submit-disconnected.test/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const form = document.createElement('form');
  const submitter = document.createElement('input');
  submitter.type = 'submit';
  form.appendChild(submitter);

  let submitCounter = 0;
  form.addEventListener('submit', event => {
    submitCounter++;
    event.preventDefault();
  });

  form.requestSubmit();
  submitter.click();
  return String(submitCounter);
})()
"#,
        )
        .expect("disconnected form requestSubmit should run");

    assert_eq!(result, "0");
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "disconnected form submission must not queue a navigation"
    );
}

#[test]
fn live_form_request_submit_rejects_empty_form_attribute_submitter() {
    let mut vm = new_storage_test_vm("https://request-submit-empty-form-attr.test/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;
  const form = document.createElement('form');
  const submitter = document.createElement('input');
  submitter.type = 'submit';
  submitter.setAttribute('form', '');
  form.appendChild(submitter);
  parent.appendChild(form);

  let submitCounter = 0;
  form.addEventListener('submit', event => {
    submitCounter++;
    event.preventDefault();
  });

  let requestSubmitError = 'missing';
  try {
    form.requestSubmit(submitter);
  } catch (error) {
    requestSubmitError = error.name;
  }

  return [
    submitter.form === null,
    requestSubmitError,
    submitCounter
  ].join('|');
})()
"#,
        )
        .expect("empty form attribute submitter should be rejected");

    assert_eq!(result, "true|NotFoundError|0");
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "empty form attribute submitter must not queue a navigation"
    );
}

#[test]
fn live_submit_button_click_dispatches_submit_event_with_submitter_and_click_order() {
    let mut vm = new_storage_test_vm("https://submit-button-click.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;

  function run(kind) {
    const form = document.createElement('form');
    const submitter = document.createElement(kind === 'button' ? 'button' : 'input');
    submitter.type = 'submit';
    if (kind === 'button') {
      submitter.textContent = 'go';
    } else {
      submitter.value = 'go';
    }
    form.appendChild(submitter);
    parent.appendChild(form);

    const out = [];
    submitter.addEventListener('click', (event) => {
      out.push([
        'click',
        event.target === submitter,
        event.currentTarget === submitter
      ].join(':'));
    }, { once: true });
    form.addEventListener('submit', (event) => {
      out.push([
        'submit',
        event instanceof SubmitEvent,
        event.submitter === submitter,
        event.target === form,
        event.currentTarget === form,
        event.cancelable,
        event.bubbles
      ].join(':'));
      event.preventDefault();
    }, { once: true });

    submitter.click();
    form.remove();
    return out.join('|');
  }

  return [run('button'), run('input')].join('||');
})()
"#,
        )
        .expect("submit button click should dispatch SubmitEvent with the active submitter");

    assert_eq!(
        result,
        "click:true:true|submit:true:true:true:true:true:true||click:true:true|submit:true:true:true:true:true:true"
    );
}
#[test]
fn live_child_click_bubbles_to_ancestor_button() {
    let mut vm = new_storage_test_vm("https://child-click-bubbles.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;
  const button = document.createElement('button');
  const outer = document.createElement('span');
  const inner = document.createElement('span');
  outer.appendChild(inner);
  button.appendChild(outer);
  parent.appendChild(button);

  const out = [];
  button.addEventListener('click', event => {
    out.push([
      event.target === inner,
      event.currentTarget === button,
      event.bubbles
    ].join(':'));
  });

  inner.click();
  button.remove();
  return out.join('|');
})()
"#,
        )
        .expect("child click should bubble to ancestor button");

    assert_eq!(result, "true:true:true");
}
#[test]
fn parsed_child_click_bubbles_to_ancestor_button() {
    let mut vm = new_parsed_test_vm(
        "https://parsed-child-click-bubbles.test/",
        r#"
<!doctype html>
<form id=form1>
  <button id=submitbutton type=submit>
    <span id=outerchild>
      <span id=innerchild>submit</span>
    </span>
  </button>
</form>
"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const button = document.getElementById('submitbutton');
  const inner = document.getElementById('innerchild');
  const out = [];
  button.addEventListener('click', event => {
    out.push([
      event.target === inner,
      event.currentTarget === button,
      event.bubbles
    ].join(':'));
  });

  inner.click();
  return out.join('|');
})()
"#,
        )
        .expect("parsed child click should bubble to ancestor button");

    assert_eq!(result, "true:true:true");
}
#[test]
fn load_handler_child_click_bubbles_to_ancestor_button() {
    let mut vm = new_parsed_test_vm(
        "https://load-child-click-bubbles.test/",
        r#"
<!doctype html>
<iframe name=frame1 id=frame1></iframe>
<form id=form1 target=frame1 action="does_not_exist.html">
  <button id=submitbutton type=submit>
    <span id=outerchild>
      <span id=innerchild>submit</span>
    </span>
  </button>
</form>
"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const out = [];
  window.addEventListener('load', () => {
    const button = document.getElementById('submitbutton');
    const inner = document.getElementById('innerchild');
    button.addEventListener('click', event => {
      out.push([
        event.target === inner,
        event.currentTarget === button,
        event.bubbles
      ].join(':'));
      event.preventDefault();
    });
    inner.click();
  });
  window.dispatchEvent(new Event('load'));
  return out.join('|');
})()
"#,
        )
        .expect("child click in load handler should bubble to ancestor button");

    assert_eq!(result, "true:true:true");
}
#[test]
fn window_load_task_nested_child_click_invokes_ancestor_button_listener() {
    let mut vm = new_parsed_test_vm(
        "https://real-load-child-click-bubbles.test/",
        r#"
<!doctype html>
<form id=form1>
  <button id=submitbutton type=submit>
    <span id=outerchild>
      <span id=innerchild>submit</span>
    </span>
  </button>
</form>
"#,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__loadClickEvents = [];
  window.addEventListener('load', () => {
    const button = document.getElementById('submitbutton');
    const inner = document.getElementById('innerchild');
    button.onclick = () => {
      globalThis.__loadClickEvents.push('property');
    };
    button.addEventListener('click', event => {
      globalThis.__loadClickEvents.push([
        event.target === inner,
        event.currentTarget === button,
        event.bubbles
      ].join(':'));
      event.preventDefault();
    });
    inner.click();
  });
})()
"#,
    )
    .expect("load click setup should evaluate");

    vm.dispatch_window_load_event()
        .expect("window load should dispatch nested click");

    let result = vm
        .eval("globalThis.__loadClickEvents.join('|')")
        .expect("load click events should be readable");

    assert_eq!(result, "property|true:true:true");
}
#[test]
fn button_activation_respects_wpt_event_cancellation_slice() {
    let mut vm = new_storage_test_vm("https://button-events-slice.test/path/index.html");

    let result = vm
        .eval(
            r#"
(() => {
  const parent = document.body || document.documentElement || document;
  const form = document.createElement('form');
  form.name = 'fm1';
  form.action = '/submit';
  const button = document.createElement('button');
  button.id = 'btn';
  form.appendChild(button);
  parent.appendChild(form);
  const out = [];

  form.onsubmit = event => {
    out.push(`submit:${button.type}`);
    event.preventDefault();
  };
  button.type = 'submit';
  button.click();

  form.onreset = event => {
    out.push(`reset:${button.type}`);
    event.preventDefault();
  };
  button.type = 'reset';
  button.click();

  form.onsubmit = () => out.push('bad-submit');
  form.onreset = () => out.push('bad-reset');
  button.type = 'button';
  button.click();

  form.onsubmit = event => {
    out.push(`dynamic-submit:${button.type}`);
    event.preventDefault();
  };
  button.onclick = () => { button.type = 'submit'; };
  button.type = 'button';
  button.click();

  form.onreset = event => {
    out.push(`dynamic-reset:${button.type}`);
    event.preventDefault();
  };
  button.onclick = () => { button.type = 'reset'; };
  button.type = 'button';
  button.click();

  return out.join('|');
})()
"#,
        )
        .expect("button activation WPT slice should evaluate");

    assert_eq!(
        result,
        "submit:submit|reset:reset|dynamic-submit:submit|dynamic-reset:reset"
    );
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "canceled or non-submit button activation must not queue navigation"
    );
}

#[test]
fn nested_form_submit_and_reset_stop_before_ancestor_form_bubble_listeners() {
    let mut vm = new_storage_test_vm("https://nested-form-events.test/path/index.html");

    let result = vm
        .eval(
            r#"
(() => {
  const out = [];
  const root = document.body || document.documentElement || document;
  for (const type of ['submit', 'reset']) {
    const outer = document.createElement('form');
    outer.id = `${type}-outer`;
    const parentControl = document.createElement('input');
    parentControl.type = type;
    outer.append(parentControl);
    root.append(outer);

    const inner = document.createElement('form');
    inner.id = `${type}-inner`;
    const childControl = document.createElement('button');
    childControl.type = type;
    inner.append(childControl);
    parentControl.append(inner);

    document.addEventListener(type, () => out.push(`${type}:document-capture`), {
      capture: true,
      once: true
    });
    document.addEventListener(type, () => out.push(`${type}:document-bubble`), {
      once: true
    });
    outer.addEventListener(type, () => out.push(`${type}:outer-capture`), {
      capture: true
    });
    outer.addEventListener(type, () => out.push(`${type}:outer-bubble`));
    parentControl.addEventListener(type, () => out.push(`${type}:parent-bubble`));
    inner.addEventListener(type, event => {
      out.push(`${type}:inner`);
      event.preventDefault();
    });

    childControl.click();
    outer.remove();
  }
  return out.join('|');
})()
"#,
        )
        .expect("nested form event propagation should evaluate");

    assert_eq!(
        result,
        "submit:document-capture|submit:outer-capture|submit:inner|submit:parent-bubble|reset:document-capture|reset:outer-capture|reset:inner|reset:parent-bubble"
    );
}

#[tokio::test]
async fn child_button_activation_self_submit_dispatches_iframe_load() {
    let mut vm = new_storage_page_task_executor_test_vm(
        "https://button-child-self-submit.test/path/page.html",
    );

    vm.eval(
        r#"
(() => {
  globalThis.__childButtonSelfSubmitLoads = [];
  const iframe = document.createElement("iframe");
  (document.body || document.documentElement || document).appendChild(iframe);
  iframe.contentDocument.body.innerHTML =
    '<form action="about:blank"><button id="submit">Submit</button></form>';
  iframe.contentDocument.querySelector("form").addEventListener("submit", () => {
    parent.__childButtonSelfSubmitLoads.push("submit");
  });
})()
"#,
    )
    .expect("child button self-submit setup should evaluate");
    vm.drain_ready_page_task_executor_turns_for_setup(&static_http_loader([]), 100)
        .await
        .unwrap();

    vm.eval(
        r#"
(() => {
  const iframe = document.querySelector("iframe");
  iframe.onload = () => {
    __childButtonSelfSubmitLoads.push("load");
  };
  iframe.contentDocument.getElementById("submit").click();
})()
"#,
    )
    .expect("child button self-submit click should evaluate");
    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );
    let handle = vm
        ._context_host
        .borrow()
        .child_browsing_context_handle_by_index(0)
        .expect("test iframe should have a child browsing context");
    let pending = vm
        ._context_host
        .borrow()
        .child_browsing_context_pending_live_navigation_for_test(handle)
        .expect("child self-submit should queue a pending child navigation");
    let crate::native_bridge::ChildBrowsingContextBootstrap::Url(url) = pending else {
        panic!("child self-submit should use URL navigation, got {pending:?}");
    };
    assert_eq!(url.as_str(), "about:blank?");
    vm.drain_ready_page_task_executor_turns_for_setup(&static_http_loader([]), 100)
        .await
        .unwrap();

    assert_eq!(
        vm.eval("__childButtonSelfSubmitLoads.join('|')")
            .expect("child button self-submit load log should evaluate"),
        "submit|load"
    );
}
#[test]
fn anchor_click_queues_pending_top_level_location_navigation() {
    let mut vm = new_storage_test_vm("https://anchor-click-navigation.test/path/index.html");

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const anchor = document.createElement('a');
  anchor.href = '/next?from=anchor#frag';
  document.body.appendChild(anchor);
  anchor.click();
})()
"#,
    )
    .expect("anchor click should execute");

    assert_eq!(
        vm.eval("location.href")
            .expect("source Location remains readable"),
        "https://anchor-click-navigation.test/path/index.html",
        "a pending hyperlink must not change the source URL before commit"
    );
    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("anchor click should queue a pending location navigation");
    assert_eq!(
        pending.url.as_str(),
        "https://anchor-click-navigation.test/next?from=anchor#frag"
    );
    assert!(
        pending.entry_seed.is_none(),
        "plain anchor click should not synthesize a history seed"
    );
}

#[test]
fn taking_protocol_handoff_location_navigation_preserves_source_location() {
    let mut vm = new_storage_test_vm("https://anchor-click-navigation.test/path/index.html");

    let source_path = vm
        .eval(
            r#"
(() => {
  location.assign('/download');
  return location.pathname;
})()
"#,
        )
        .expect("location assignment should evaluate");
    assert_eq!(source_path, "/path/index.html");

    let pending_url = vm
        .take_pending_document_location_navigation()
        .map(|pending| pending.url)
        .expect("location assignment should queue a protocol-visible navigation");
    assert_eq!(
        pending_url.as_str(),
        "https://anchor-click-navigation.test/download"
    );

    let handoff_source_path = vm
        .eval("location.pathname")
        .expect("source location should remain readable after handoff");
    assert_eq!(handoff_source_path, source_path);
}

#[test]
fn anchor_same_document_fragment_click_does_not_queue_top_level_navigation() {
    let mut vm = new_storage_test_vm("https://anchor-fragment.test/path/index.html");

    vm.eval(
        r##"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const target = document.createElement('section');
  target.id = 'target';
  const anchor = document.createElement('a');
  anchor.href = '#target';
  document.body.append(anchor, target);
  anchor.click();
})()
"##,
    )
    .expect("same-document fragment anchor click should execute");

    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "same-document fragment anchor clicks must not queue a top-level reload"
    );
}
#[test]
fn anchor_default_action_reads_the_post_click_html_target() {
    for target in ["", "_SeLf"] {
        let mut vm = new_storage_html_test_vm("https://anchor-target.test/base/");
        vm.eval(&format!(
            r#"
            const link = document.body.appendChild(document.createElement("a"));
            link.href = "before";
            link.setAttributeNS("urn:other", "target", "_blank");
            link.target = "_blank";
            link.addEventListener("click", () => {{
                link.target = "{target}";
                link.href = "after";
            }});
            link.click();
        "#
        ))
        .unwrap();
        let pending = vm
            .take_pending_location_navigation_with_seed()
            .expect("current window");
        assert_eq!(
            pending.url.as_str(),
            "https://anchor-target.test/base/after"
        );
    }
}

#[test]
fn anchor_top_and_parent_targets_queue_plain_top_level_navigation() {
    for target in ["_top", "_parent", "_ToP", "_PaReNt", "_SeLf"] {
        let mut vm = new_storage_test_vm("https://anchor-target-navigation.test/path/index.html");

        vm.eval(&format!(
            r#"
(() => {{
  if (!document.documentElement) {{
    document.appendChild(document.createElement('html'));
  }}
  if (!document.body) {{
    document.documentElement.appendChild(document.createElement('body'));
  }}
  const anchor = document.createElement('a');
  anchor.href = '/next?target={target}#frag';
  anchor.target = '{target}';
  document.body.appendChild(anchor);
  anchor.click();
}})()
"#
        ))
        .expect("anchor click should execute");

        let pending = vm
            .take_pending_location_navigation_with_seed()
            .expect("targeted anchor click should queue a pending location navigation");
        assert_eq!(
            pending.url.as_str(),
            format!("https://anchor-target-navigation.test/next?target={target}#frag")
        );
        assert!(
            pending.entry_seed.is_none(),
            "{target} anchor click should not synthesize a history seed"
        );
    }
}
#[cfg(feature = "devtools")]
#[test]
fn anchor_download_click_returns_pending_download_without_navigation() {
    let mut vm = new_parsed_test_vm(
        "https://anchor-download-navigation.test/path/index.html",
        r#"<html><body>
            <a href="/download.txt" download="saved.txt">download</a>
        </body></html>"#,
    );
    vm.eval(
        r#"
(() => {
  document.querySelector('a').focus();
})()
"#,
    )
    .expect("anchor focus should succeed");

    let outcome = vm
        .dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .expect("keydown Enter should dispatch");
    assert!(outcome.handled);
    let pending_download = outcome
        .pending_download
        .expect("download anchor activation should return a pending download activation");
    assert_eq!(
        pending_download.url,
        "https://anchor-download-navigation.test/download.txt"
    );
    assert_eq!(
        pending_download.suggested_filename.as_deref(),
        Some("saved.txt")
    );
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "download anchor click should not queue a pending location navigation"
    );
}

#[test]
fn download_aborts_navigation_before_click_returns_even_when_download_proceeds() {
    let mut vm = new_parsed_test_vm(
        "https://download.test/",
        r#"<!doctype html><a href="/file.txt" download>download</a>"#,
    );
    for cancel in [false, true] {
        let result = vm
            .eval(&format!(
                r#"
(() => {{
  const events = [];
  let signal;
  navigation.onnavigate = e => {{
    events.push(e.type);
    signal = e.signal;
    signal.onabort = () => events.push('abort');
    if ({cancel}) e.preventDefault();
  }};
  navigation.onnavigateerror = e => events.push(e.type, e.error.name, e.error === signal.reason);
  navigation.onnavigatesuccess = e => events.push(e.type);
  document.querySelector('a').click();
  return events.join('|');
}})()
"#
            ))
            .unwrap();
        assert_eq!(result, "navigate|abort|navigateerror|AbortError|true");
        assert_eq!(
            vm.take_pending_download_activations().len(),
            usize::from(!cancel)
        );
        assert!(vm.take_pending_location_navigation_with_seed().is_none());
    }
}

#[test]
fn download_navigate_event_preserves_the_url_and_distinguishes_empty_fragments() {
    let mut vm = new_parsed_test_vm(
        "https://download.test/file%23name",
        r#"<!doctype html><a download="file.bin">download</a>"#,
    );
    let result = vm
        .eval(
            r#"
const link = document.querySelector('a');
const seen = [];
navigation.onnavigate = event => {
  event.preventDefault();
  seen.push([event.destination.url, event.destination.sameDocument, event.hashChange]);
};
for (const href of ['data:application/octet-stream;base64,QQ==', location.href, '#', '/other#part']) {
  link.href = href;
  link.click();
}
JSON.stringify(seen)
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        serde_json::json!([
            ["data:application/octet-stream;base64,QQ==", false, false],
            ["https://download.test/file%23name", false, false],
            ["https://download.test/file%23name#", true, true],
            ["https://download.test/other#part", false, false],
        ])
        .to_string()
    );
    assert!(vm.take_pending_download_activations().is_empty());
}

#[test]
fn anchor_download_activation_uses_only_the_html_attribute() {
    let mut vm = new_parsed_test_vm(
        "https://link-download.test/",
        r#"<!doctype html><a id="link" href="/file.txt">download</a>"#,
    );
    vm.eval("link.setAttributeNS('urn:other', 'download', 'foreign.txt'); link.click()")
        .unwrap();
    assert!(vm.take_pending_download_activations().is_empty());
    assert!(vm.take_pending_location_navigation_with_seed().is_some());

    for (name, expected) in [("saved.txt", Some("saved.txt")), ("", None)] {
        vm.eval(&format!(
            "link.setAttributeNS(null, 'download', '{name}'); link.click()"
        ))
        .unwrap();
        let downloads = vm.take_pending_download_activations();
        assert_eq!(downloads.len(), 1);
        assert_eq!(downloads[0].suggested_filename.as_deref(), expected);
        assert!(vm.take_pending_location_navigation_with_seed().is_none());
    }
}

#[test]
fn anchor_download_synthetic_click_records_pending_download_without_navigation() {
    let mut vm = new_parsed_test_vm(
        "https://anchor-download-synthetic-click.test/path/index.html",
        r#"<html><body>
            <a id="download_link" href="/download.txt" download="saved.txt">download</a>
        </body></html>"#,
    );

    vm.eval("download_link.click(); 'done'")
        .expect("synthetic anchor click should execute");

    let pending_downloads = vm.take_pending_download_activations();
    assert_eq!(pending_downloads.len(), 1);
    assert_eq!(
        pending_downloads[0].url,
        "https://anchor-download-synthetic-click.test/download.txt"
    );
    assert_eq!(
        pending_downloads[0].suggested_filename.as_deref(),
        Some("saved.txt")
    );
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "download anchor synthetic click should not queue a pending location navigation"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn trusted_alt_click_downloads_an_anchor_without_a_download_attribute() {
    let mut vm = new_rendered_test_vm(
        "https://anchor-alt-download.test/path/index.html",
        r#"<!doctype html><html><head><style>
            body { margin: 0; }
            #download_link { display: block; width: 100px; height: 100px; }
        </style></head><body>
            <a id="download_link" href="/download.txt">download</a>
        </body></html>"#,
    );

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");

    vm.dispatch_mouse_input(
        20.0,
        20.0,
        "mousedown",
        0,
        None,
        1,
        0.0,
        0.0,
        crate::runtime::RendererPointerEventProperties::default(),
        1,
        false,
        MouseDispatchCompletion::FinishTurn,
    )
    .expect("alt mousedown should dispatch");
    let outcome = vm
        .dispatch_mouse_input(
            20.0,
            20.0,
            "mouseup",
            0,
            None,
            1,
            0.0,
            0.0,
            crate::runtime::RendererPointerEventProperties::default(),
            1,
            false,
            MouseDispatchCompletion::FinishTurn,
        )
        .expect("alt mouseup should dispatch");

    let pending_download = outcome
        .pending_download
        .expect("trusted alt click should request a download");
    assert_eq!(
        pending_download.url,
        "https://anchor-alt-download.test/download.txt"
    );
    assert!(pending_download.suggested_filename.is_none());
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
    assert!(vm.take_pending_popup_activations().is_empty());
}

#[cfg(feature = "devtools")]
#[test]
fn alt_input_does_not_turn_window_open_into_a_download_or_background_popup() {
    let mut vm = new_storage_test_vm("https://alt-window-open.test/path/index.html");
    vm.eval(
        r#"const html = document.createElement('html');
        const body = document.createElement('body');
        body.style.margin = '0';
        const button = document.createElement('button');
        button.style.cssText = 'display:block;width:100px;height:100px';
        button.addEventListener('click', () => window.open('/target', '_blank'));
        body.appendChild(button);
        html.appendChild(body);
        document.appendChild(html);
        'installed'"#,
    )
    .expect("Alt window.open fixture should initialize");

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");

    vm.dispatch_mouse_input(
        20.0,
        20.0,
        "mousedown",
        0,
        None,
        1,
        0.0,
        0.0,
        crate::runtime::RendererPointerEventProperties::default(),
        1,
        false,
        MouseDispatchCompletion::FinishTurn,
    )
    .expect("Alt mousedown should dispatch");
    let outcome = vm
        .dispatch_mouse_input(
            20.0,
            20.0,
            "mouseup",
            0,
            None,
            1,
            0.0,
            0.0,
            crate::runtime::RendererPointerEventProperties::default(),
            1,
            false,
            MouseDispatchCompletion::FinishTurn,
        )
        .expect("Alt mouseup should dispatch");

    assert!(outcome.pending_download.is_none());
    let popups = vm.take_pending_popup_activations();
    assert_eq!(popups.len(), 1);
    assert_eq!(
        popups[0].disposition(),
        crate::RendererPopupDisposition::Foreground
    );
}

#[cfg(feature = "devtools")]
#[test]
fn window_open_in_click_listener_uses_current_input_event() {
    #[cfg(target_os = "macos")]
    let (platform_modifier, synthetic_modifier) = (4, "metaKey: true");
    #[cfg(not(target_os = "macos"))]
    let (platform_modifier, synthetic_modifier) = (2, "ctrlKey: true");

    let mut trusted = new_storage_test_vm("https://window-open-input-policy.test/path/index.html");
    trusted
        .eval(
            r#"
(() => {
  const html = document.createElement('html');
  const body = document.createElement('body');
  body.style.margin = '0';
  const button = document.createElement('button');
  button.id = 'go';
  button.type = 'button';
  button.style.cssText = 'display:block;width:100px;height:100px';
  button.onclick = () => window.open('/trusted', '_blank');
  body.appendChild(button);
  html.appendChild(body);
  document.appendChild(html);
})()
"#,
        )
        .expect("trusted window.open fixture should initialize");

    trusted
        .publish_layout_for_test()
        .expect("publish geometry before coordinate input");
    trusted
        .dispatch_mouse_input(
            20.0,
            20.0,
            "mousedown",
            0,
            None,
            1,
            0.0,
            0.0,
            crate::runtime::RendererPointerEventProperties::default(),
            platform_modifier,
            false,
            MouseDispatchCompletion::FinishTurn,
        )
        .expect("new-tab-modified mousedown should dispatch");
    trusted
        .dispatch_mouse_input(
            20.0,
            20.0,
            "mouseup",
            0,
            None,
            1,
            0.0,
            0.0,
            crate::runtime::RendererPointerEventProperties::default(),
            platform_modifier,
            false,
            MouseDispatchCompletion::FinishTurn,
        )
        .expect("new-tab-modified mouseup should dispatch");
    let trusted_popups = trusted.take_pending_popup_activations();
    assert_eq!(trusted_popups.len(), 1);
    assert_eq!(
        trusted_popups[0].disposition(),
        crate::RendererPopupDisposition::Background
    );

    let mut synthetic =
        new_storage_test_vm("https://window-open-synthetic-policy.test/path/index.html");
    synthetic
        .eval(
            r#"
(() => {
  const html = document.createElement('html');
  const body = document.createElement('body');
  const button = document.createElement('button');
  button.id = 'go';
  button.type = 'button';
  button.onclick = () => window.open('/synthetic', '_blank');
  body.appendChild(button);
  html.appendChild(body);
  document.appendChild(html);
})()
"#,
        )
        .expect("synthetic window.open fixture should initialize");
    synthetic
        .eval(&format!(
            "go.dispatchEvent(new MouseEvent('click', {{ button: 0, {synthetic_modifier} }})); 'done'"
        ))
        .expect("synthetic modified click should dispatch");
    let synthetic_popups = synthetic.take_pending_popup_activations();
    assert_eq!(synthetic_popups.len(), 1);
    assert_eq!(
        synthetic_popups[0].disposition(),
        crate::RendererPopupDisposition::Foreground,
        "a synthesized modifier cannot create a tab-under"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn current_mouseup_input_covers_pointer_mouse_click_and_microtask_callbacks() {
    #[cfg(target_os = "macos")]
    let platform_modifier = 4;
    #[cfg(not(target_os = "macos"))]
    let platform_modifier = 2;

    let mut vm = new_storage_test_vm("https://window-open-input-scope.test/path/index.html");
    vm.eval(
        r#"
(() => {
  const html = document.createElement('html');
  const body = document.createElement('body');
  body.style.margin = '0';
  const button = document.createElement('button');
  button.style.cssText = 'display:block;width:100px;height:100px';
  const nested = document.createElement('button');
  nested.addEventListener('click', () => window.open('/nested-click', '_blank'));
  button.addEventListener('pointerup', () => window.open('/pointerup', '_blank'));
  button.addEventListener('mouseup', () => window.open('/mouseup', '_blank'));
  button.addEventListener('click', () => {
    window.open('/click', '_blank');
    nested.click();
    Promise.resolve().then(() => window.open('/microtask', '_blank'));
  });
  body.append(button, nested);
  html.appendChild(body);
  document.appendChild(html);
})()
"#,
    )
    .expect("current input scope fixture should initialize");

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");

    vm.dispatch_mouse_input(
        20.0,
        20.0,
        "mousedown",
        0,
        None,
        1,
        0.0,
        0.0,
        crate::runtime::RendererPointerEventProperties::default(),
        platform_modifier,
        false,
        MouseDispatchCompletion::FinishTurn,
    )
    .expect("new-tab-modified mousedown should dispatch");
    vm.dispatch_mouse_input(
        20.0,
        20.0,
        "mouseup",
        0,
        None,
        1,
        0.0,
        0.0,
        crate::runtime::RendererPointerEventProperties::default(),
        platform_modifier,
        false,
        MouseDispatchCompletion::FinishTurn,
    )
    .expect("new-tab-modified mouseup should dispatch");

    let popups = vm.take_pending_popup_activations();
    assert_eq!(
        popups.iter().map(|popup| popup.url()).collect::<Vec<_>>(),
        vec![
            "https://window-open-input-scope.test/pointerup",
            "https://window-open-input-scope.test/mouseup",
            "https://window-open-input-scope.test/click",
            "https://window-open-input-scope.test/nested-click",
            "https://window-open-input-scope.test/microtask",
        ]
    );
    assert!(
        popups
            .iter()
            .all(|popup| { popup.disposition() == crate::RendererPopupDisposition::Background })
    );

    vm.eval("window.open('/after-input', '_blank'); 'done'")
        .expect("post-input window.open should evaluate");
    let after_input = vm.take_pending_popup_activations();
    assert_eq!(after_input.len(), 1);
    assert_eq!(
        after_input[0].disposition(),
        crate::RendererPopupDisposition::Foreground,
        "the real input policy must be restored after its dispatch turn"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn middle_auxclick_runs_the_anchor_default_action_in_the_background() {
    let mut vm = new_storage_test_vm("https://middle-auxclick.test/path/index.html");
    vm.eval(
        r#"const html = document.createElement('html');
        const body = document.createElement('body');
        body.style.margin = '0';
        const link = document.createElement('a');
        link.href = '/anchor-target';
        link.style.cssText = 'display:block;width:100px;height:100px';
        body.appendChild(link);
        html.appendChild(body);
        document.appendChild(html);
        window.__auxclickEvents = [];
        link.addEventListener('auxclick', event => {
            __auxclickEvents.push(`${event.type}:${event.button}:${event.isTrusted}`);
            if (event.button === 1) window.open('/listener-target', '_blank');
        }); 'installed'"#,
    )
    .expect("auxclick listener should install");

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");

    vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousedown", 1, None, 0.0, 0.0)
        .expect("middle mousedown should dispatch");
    let outcome = vm
        .dispatch_mouse_event_at_point(20.0, 20.0, "mouseup", 1, None, 0.0, 0.0)
        .expect("middle mouseup should dispatch");
    assert!(outcome.handled);
    assert!(!outcome.triggered_top_level_navigation);
    assert_eq!(
        vm.eval("__auxclickEvents.join('|')")
            .expect("auxclick event log should evaluate"),
        "auxclick:1:true"
    );

    let popups = vm.take_pending_popup_activations();
    assert_eq!(
        popups.iter().map(|popup| popup.url()).collect::<Vec<_>>(),
        vec![
            "https://middle-auxclick.test/listener-target",
            "https://middle-auxclick.test/anchor-target",
        ]
    );
    assert!(
        popups
            .iter()
            .all(|popup| { popup.disposition() == crate::RendererPopupDisposition::Background })
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[test]
fn secondary_auxclick_dispatches_without_following_the_link() {
    let mut vm = new_storage_html_test_vm("https://secondary-auxclick.test/");
    vm.eval(
        r#"
        document.body.style.margin = '0';
        const link = document.createElement('a');
        link.href = '/destination';
        link.style.cssText = 'display:block;width:100px;height:100px';
        document.body.append(link);
        const events = [];
        for (const type of ['contextmenu', 'auxclick']) {
            link.addEventListener(type, event => events.push([event.type, event.button]));
        }
        "#,
    )
    .unwrap();
    vm.publish_layout_for_test().unwrap();
    vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousedown", 2, None, 0.0, 0.0)
        .unwrap();
    let outcome = vm
        .dispatch_mouse_event_at_point(20.0, 20.0, "mouseup", 2, None, 0.0, 0.0)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["contextmenu",2],["auxclick",2]]"#
    );
    assert!(!outcome.triggered_top_level_navigation);
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
    assert!(vm.take_pending_popup_activations().is_empty());
}

#[cfg(feature = "devtools")]
#[test]
fn canceling_middle_auxclick_suppresses_the_anchor_default_action() {
    let mut vm = new_storage_test_vm("https://middle-auxclick-canceled.test/path/index.html");
    vm.eval(
        r#"const html = document.createElement('html');
        const body = document.createElement('body');
        body.style.margin = '0';
        const link = document.createElement('a');
        link.href = '/anchor-target';
        link.style.cssText = 'display:block;width:100px;height:100px';
        link.addEventListener('auxclick', event => event.preventDefault());
        body.appendChild(link);
        html.appendChild(body);
        document.appendChild(html);
        'installed'"#,
    )
    .expect("canceling auxclick listener should install");

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");

    vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousedown", 1, None, 0.0, 0.0)
        .expect("middle mousedown should dispatch");
    vm.dispatch_mouse_event_at_point(20.0, 20.0, "mouseup", 1, None, 0.0, 0.0)
        .expect("middle mouseup should dispatch");

    assert!(vm.take_pending_popup_activations().is_empty());
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[test]
fn enter_key_window_open_inherits_the_real_input_modifiers() {
    #[cfg(target_os = "macos")]
    let platform_modifier = 4;
    #[cfg(not(target_os = "macos"))]
    let platform_modifier = 2;

    let mut vm = new_storage_test_vm("https://enter-window-open.test/path/index.html");
    vm.eval(
        r#"const html = document.createElement('html');
            const body = document.createElement('body');
            const button = document.createElement('button');
            body.appendChild(button);
            html.appendChild(body);
            document.appendChild(html);
            button.addEventListener('click', () => window.open('/target', '_blank'));
            button.focus();
            'installed'"#,
    )
    .expect("Enter activation fixture should initialize");

    vm.dispatch_key_event(
        "keydown",
        "Enter",
        "Enter",
        "",
        platform_modifier,
        false,
        false,
    )
    .expect("new-tab-modified Enter should dispatch");

    let popups = vm.take_pending_popup_activations();
    assert_eq!(popups.len(), 1);
    assert_eq!(
        popups[0].disposition(),
        crate::RendererPopupDisposition::Background
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_activation_click_preserves_modifiers() {
    let mut vm = new_parsed_test_vm(
        "https://keyboard-activation-modifiers.test/path/index.html",
        r#"<html><body>
            <input id="box" type="checkbox">
            <button id="button" type="button">Run</button>
        </body></html>"#,
    );
    vm.eval(
        r#"
(() => {
  window.__clickLog = [];
  for (const id of ['box', 'button']) {
    document.getElementById(id).addEventListener('click', event => {
      __clickLog.push(`${id}:${event.detail}:${event.ctrlKey}:${event.shiftKey}:${event.altKey}:${event.metaKey}`);
    });
  }
  document.getElementById('box').focus();
})()
"#,
    )
    .expect("keyboard activation setup should evaluate");

    const CTRL_SHIFT_MODIFIERS: u8 = 2 | 8;
    vm.dispatch_key_event(
        "keydown",
        " ",
        "Space",
        "",
        CTRL_SHIFT_MODIFIERS,
        false,
        false,
    )
    .expect("space keydown should dispatch");
    let checkbox_outcome = vm
        .dispatch_key_event(
            "keyup",
            " ",
            "Space",
            "",
            CTRL_SHIFT_MODIFIERS,
            false,
            false,
        )
        .expect("space keyup should dispatch");
    assert!(checkbox_outcome.handled);

    vm.eval("document.getElementById('button').focus()")
        .expect("button focus should evaluate");
    let button_outcome = vm
        .dispatch_key_event(
            "keydown",
            "Enter",
            "Enter",
            "",
            CTRL_SHIFT_MODIFIERS,
            false,
            false,
        )
        .expect("enter keydown should dispatch");
    assert!(button_outcome.handled);

    let result = vm
        .eval("`${document.getElementById('box').checked}|${__clickLog.join('|')}`")
        .expect("keyboard activation modifier probe should evaluate");

    assert_eq!(
        result,
        "true|box:0:true:true:false:false|button:0:true:true:false:false"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn image_submit_click_coordinates_use_live_layout_geometry() {
    let mut vm = new_rendered_test_vm(
        "https://image-submit-coordinates.test/path/index.html",
        r#"<!doctype html><html><head><style>
            body { margin: 0; }
            #photo {
                position: absolute;
                left: 100px;
                top: 50px;
                width: 80px;
                height: 40px;
                border: 0;
                padding: 0;
            }
        </style></head><body>
            <form id="form"><input id="photo" type="image" name="photo"></form>
        </body></html>"#,
    );
    vm.eval(
        r#"
const form = document.getElementById('form');
form.addEventListener('submit', event => {
  event.preventDefault();
  globalThis.__imageSubmitEntries = JSON.stringify(
    Array.from(new FormData(form, event.submitter))
  );
});
"#,
    )
    .expect("image submit coordinate fixture should initialize");

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");

    vm.dispatch_mouse_event_at_point(125.4, 68.6, "mousedown", 0, None, 0.0, 0.0)
        .expect("image submitter mousedown should dispatch");
    let outcome = vm
        .dispatch_mouse_event_at_point(125.4, 68.6, "mouseup", 0, None, 0.0, 0.0)
        .expect("image submitter mouseup should dispatch");
    assert!(outcome.handled);

    let entries = vm
        .eval("globalThis.__imageSubmitEntries")
        .expect("image submit coordinate entries should evaluate");
    assert_eq!(entries, r#"[["photo.x","25"],["photo.y","19"]]"#);
}

#[cfg(feature = "devtools")]
#[test]
fn button_click_listener_window_open_self_reports_top_level_navigation() {
    let mut vm = new_rendered_test_vm(
        "https://button-open-self-outcome.test/path/index.html",
        r#"<html><body>
            <button id="go" type="button" onclick="window.open('/next', '_self')">go</button>
        </body></html>"#,
    );

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");

    vm.dispatch_mouse_event_at_point(20.0, 20.0, "mousedown", 0, None, 0.0, 0.0)
        .expect("button mousedown should dispatch");
    let outcome = vm
        .dispatch_mouse_event_at_point(20.0, 20.0, "mouseup", 0, None, 0.0, 0.0)
        .expect("button mouseup should dispatch");

    assert!(outcome.handled);
    assert!(
        outcome.triggered_top_level_navigation,
        "click listener window.open(_self) must be reported to protocol input completion"
    );
    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("window.open(_self) should queue a top-level navigation");
    assert_eq!(
        pending.url.as_str(),
        "https://button-open-self-outcome.test/next"
    );
}

#[test]
fn cross_port_anchor_click_dispatches_non_interceptable_navigate_event() {
    let mut vm = new_storage_test_vm("http://127.0.0.1:8000/page.html");

    let result = vm
        .eval(
            r#"
if (!document.documentElement) {
  document.appendChild(document.createElement('html'));
}
if (!document.body) {
  document.documentElement.appendChild(document.createElement('body'));
}
const anchor = document.createElement('a');
anchor.href = 'http://127.0.0.1:8800/';
document.body.appendChild(anchor);
let seen = null;
navigation.onnavigate = event => {
  seen = [
    event.navigationType,
    event.canIntercept,
    event.destination.sameDocument,
    event.sourceElement === anchor
  ].join('|');
  event.preventDefault();
};
anchor.click();
seen
"#,
        )
        .expect("cross-port anchor navigate event probe should evaluate");

    assert_eq!(result, "push|false|false|true");
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "prevented cross-port anchor navigate event should not queue a location navigation"
    );
}
#[test]
fn iframe_anchor_download_click_dispatches_child_navigate_event() {
    let mut vm = new_storage_test_vm("https://iframe-download-navigation.test/page.html");

    vm.eval(
        r#"
const frame = document.createElement('iframe');
frame.srcdoc = '<p>committed child</p>';
if (!document.documentElement) {
  document.appendChild(document.createElement('html'));
}
if (!document.body) {
  document.documentElement.appendChild(document.createElement('body'));
}
document.body.appendChild(frame);
"#,
    )
    .expect("committed download child should evaluate");
    vm.drain_pending_child_frame_work_for_test();

    let result = vm
        .eval(
            r#"
let topNavigate = false;
let childNavigate = false;
navigation.onnavigate = () => { topNavigate = true; };
frame.contentWindow.navigation.onnavigate = event => {
  childNavigate = [
    event.navigationType,
    event.downloadRequest
  ].join('|');
  event.preventDefault();
};
const anchor = frame.contentDocument.createElement('a');
anchor.href = '?download';
anchor.download = '';
frame.contentDocument.body.appendChild(anchor);
anchor.click();
`${topNavigate}:${childNavigate}`
"#,
        )
        .expect("iframe download anchor navigate event probe should evaluate");

    assert_eq!(result, "false:push|");
}
#[cfg(feature = "devtools")]
#[test]
fn file_input_click_returns_pending_file_chooser_activation() {
    const FILE_INPUT_HIT_X: f64 = 20.0;
    const FILE_INPUT_HIT_Y: f64 = 20.0;

    let mut vm = new_rendered_test_vm(
        "https://file-input-click.test/path/index.html",
        r#"<html><body>
            <input id="picker" type="file" multiple>
        </body></html>"#,
    );
    let lifecycle = crate::runtime::RendererDocumentLifecycleJournalHandle::new_initial(
        crate::runtime::PageId::new_for_testing(91),
    );
    let source_document = lifecycle.identity();
    vm.set_root_document_lifecycle(lifecycle);

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");
    vm.dispatch_mouse_event_at_point(
        FILE_INPUT_HIT_X,
        FILE_INPUT_HIT_Y,
        "mousedown",
        0,
        None,
        0.0,
        0.0,
    )
    .expect("file input mousedown should dispatch");
    let outcome = vm
        .dispatch_mouse_event_at_point(
            FILE_INPUT_HIT_X,
            FILE_INPUT_HIT_Y,
            "mouseup",
            0,
            None,
            0.0,
            0.0,
        )
        .expect("file input mouseup should dispatch");
    assert!(outcome.handled);
    let file_chooser = outcome
        .pending_file_chooser
        .expect("file input activation should queue a pending file chooser activation");
    assert_eq!(file_chooser.source_document(), source_document);
    assert_eq!(file_chooser.source_frame_id(), None);
    assert_eq!(file_chooser.backend_node_id(), 0);
    assert!(file_chooser.node_id.is_some());
    assert!(file_chooser.allow_multiple());
}

#[test]
fn file_input_click_document_open_matches_chromium_activation_state() {
    let cases = [
        ("file", "", "file", false, Some(false)),
        ("file", "picker.type = 'text';", "text", false, None),
        ("file", "picker.multiple = true;", "file", true, Some(true)),
        ("text", "picker.type = 'file';", "file", false, Some(false)),
    ];

    for (index, (initial_type, mutation, expected_type, expected_multiple, expected_chooser)) in
        cases.into_iter().enumerate()
    {
        let mut vm = new_parsed_test_vm(
            "https://file-input-document-open.test/path/index.html",
            &format!(r#"<html><body><input id="picker" type="{initial_type}"></body></html>"#),
        );
        let lifecycle = crate::runtime::RendererDocumentLifecycleJournalHandle::new_initial(
            crate::runtime::PageId::new_for_testing(93 + index as u64),
        );
        let source_document = lifecycle.identity();
        vm.set_root_document_lifecycle(lifecycle.clone());
        let picker_handle = vm
            .document_runtime
            .get_element_by_id("picker")
            .expect("source file input should exist");

        let retained_state = vm
            .eval(&format!(
            r#"
const picker = document.getElementById('picker');
picker.addEventListener('click', () => {{
  {mutation}
  document.open();
  document.write('<!doctype html><input id="replacement" type="file">');
  document.close();
}});
picker.click();
`${{picker.type}}|${{picker.multiple}}|${{picker.isConnected}}|${{document.getElementById('replacement') instanceof HTMLInputElement}}`
"#
        ))
            .expect("file input listener should replace the Document during activation");

        assert_eq!(
            retained_state,
            format!("{expected_type}|{expected_multiple}|false|true"),
            "the source wrapper must still address the detached source element"
        );

        assert_ne!(
            lifecycle.identity(),
            source_document,
            "the listener must replace the Document before the default action finishes"
        );
        let retained_picker = vm
            .document_runtime
            .dom_host()
            .node(picker_handle)
            .and_then(crate::dom::native::Node::as_element)
            .expect("the detached source input should retain its native node identity");
        assert!(retained_picker.is_html_input());
        assert_eq!(retained_picker.input_type().as_ref(), expected_type);
        assert_eq!(
            retained_picker.attribute("multiple").is_some(),
            expected_multiple
        );
        assert!(!vm.document_runtime.dom_host().is_connected(picker_handle));
        let replacement_handle = vm
            .document_runtime
            .get_element_by_id("replacement")
            .expect("replacement input should exist");
        assert_ne!(replacement_handle, picker_handle);
        assert!(replacement_handle.index() > picker_handle.index());

        let activations = vm.take_pending_file_chooser_activations();
        match expected_chooser {
            Some(allow_multiple) => {
                assert_eq!(activations.len(), 1);
                let activation = &activations[0];
                assert_eq!(activation.source_document(), source_document);
                assert_eq!(activation.source_frame_id(), None);
                assert_eq!(activation.node_id, Some(picker_handle));
                assert!(
                    activation.backend_node_id() >= moli_page_types::RENDERER_BACKEND_NODE_ID_START,
                    "the producer must freeze a renderer backend id before document.open() \
                     retires the source Document"
                );
                assert_eq!(activation.allow_multiple(), allow_multiple);
            }
            None => assert!(
                activations.is_empty(),
                "changing the activated element away from type=file must cancel the chooser"
            ),
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn webdriver_bidi_file_prompt_handler_dispatches_trusted_cancel_without_pending_chooser() {
    let mut vm = new_parsed_test_vm(
        "https://file-input-bidi-cancel.test/path/index.html",
        r#"<html><body></body></html>"#,
    );
    let message = serde_json::json!({
        "id": 7,
        "method": "Runtime.evaluate",
        "params": {
            "expression": r#"
(() => {
  const picker = document.createElement('input');
  picker.type = 'file';
  let trusted = 'missing';
  picker.addEventListener('cancel', event => {
    trusted = String(event.isTrusted);
  });
  document.body.appendChild(picker);
  picker.click();
  return trusted;
})()
"#,
            "awaitPromise": false,
            "returnByValue": true,
            "userGesture": true,
            "__moliWebDriverBidiFilePromptHandler": "accept"
        }
    });
    let messages = vm
        .dispatch_inspector_protocol_message(&message.to_string())
        .expect("Runtime.evaluate with BiDi file handler should dispatch");
    let response = messages
        .iter()
        .find(|message| message["id"] == serde_json::json!(7))
        .expect("Runtime.evaluate response");
    assert_eq!(
        response["result"]["result"]["value"],
        serde_json::json!("true")
    );
    assert!(
        vm.take_pending_file_chooser_activations().is_empty(),
        "auto-canceled BiDi file prompt must not leave a pending chooser"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn label_click_for_file_input_returns_pending_file_chooser_activation() {
    const LABEL_HIT_X: f64 = 20.0;
    const LABEL_HIT_Y: f64 = 20.0;

    let mut vm = new_rendered_test_vm(
        "https://file-label-click.test/path/index.html",
        r#"<html><body>
            <label for="picker" style="display:block;width:120px;height:40px">Choose file</label>
            <input id="picker" type="file" multiple style="display:block;margin-top:20px">
        </body></html>"#,
    );
    let lifecycle = crate::runtime::RendererDocumentLifecycleJournalHandle::new_initial(
        crate::runtime::PageId::new_for_testing(92),
    );
    let source_document = lifecycle.identity();
    vm.set_root_document_lifecycle(lifecycle);

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");
    vm.dispatch_mouse_event_at_point(LABEL_HIT_X, LABEL_HIT_Y, "mousedown", 0, None, 0.0, 0.0)
        .expect("label mousedown should dispatch");
    let outcome = vm
        .dispatch_mouse_event_at_point(LABEL_HIT_X, LABEL_HIT_Y, "mouseup", 0, None, 0.0, 0.0)
        .expect("label mouseup should dispatch");

    assert!(outcome.handled);
    let file_chooser = outcome
        .pending_file_chooser
        .expect("label activation should propagate the file input chooser");
    assert_eq!(file_chooser.source_document(), source_document);
    assert_eq!(file_chooser.source_frame_id(), None);
    assert_eq!(file_chooser.backend_node_id(), 0);
    assert!(file_chooser.node_id.is_some());
    assert!(file_chooser.allow_multiple());
}

#[test]
fn dispatched_label_click_preserves_modifiers_for_control_activation() {
    let mut vm = new_parsed_test_vm(
        "https://label-dispatched-click.test/path/index.html",
        r#"<html><body>
            <label id="label" for="box">Toggle</label>
            <input id="box" type="checkbox">
        </body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const label = document.getElementById('label');
  const box = document.getElementById('box');
  const clicks = [];
  box.addEventListener('click', event => {
    clicks.push(`${event.ctrlKey}:${event.shiftKey}:${event.altKey}:${event.metaKey}`);
  });
  const allowed = label.dispatchEvent(new MouseEvent('click', {
    bubbles: true,
    cancelable: true,
    ctrlKey: true,
    shiftKey: true
  }));
  return `${allowed}|${box.checked}|${clicks.join('|')}`;
})()
"#,
        )
        .expect("dispatched label click should evaluate");

    assert_eq!(result, "true|true|true:true:false:false");
}

#[test]
fn label_activation_uses_html_attributes_to_identify_interactive_children() {
    let mut vm = new_parsed_test_vm(
        "https://label-interactive-content.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          for (const [tag, name] of [['a', 'href'], ['video', 'controls'], ['audio', 'controls']]) {
            const box = document.createElement('input');
            box.type = 'checkbox';
            const label = document.createElement('label');
            const child = document.createElement(tag);
            label.append(box, child);
            document.body.append(label);
            child.setAttributeNS('urn:other', name, '#missing');
            child.click();
            if (!box.checked) return false;
            child.setAttributeNS(null, name, '#missing');
            child.click();
            if (!box.checked) return false;
          }
          return true;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn area_link_descendants_do_not_activate_label_controls() {
    let mut vm = new_parsed_test_vm(
        "https://label-area-click.test/path/index.html",
        r#"<html><body></body></html>"#,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const results = [];
  for (const controlName of ['checkbox', 'button']) {
    const label = document.createElement('label');
    const control = document.createElement('input');
    control.type = controlName === 'checkbox' ? 'checkbox' : 'button';
    let controlClicks = 0;
    control.addEventListener('click', () => controlClicks++);
    const area = document.createElement('area');
    area.href = `#${controlName}`;
    label.append(control, area);
    document.body.append(label);
    area.click();
    results.push(`${controlName}:${control.checked}:${controlClicks}`);
  }
  return results.join('|');
})()
"#,
        )
        .expect("label area activation probe should evaluate");

    assert_eq!(result, "checkbox:false:0|button:false:0");
}

#[test]
fn summary_click_respects_interactive_descendants_before_dispatch() {
    let mut vm = new_parsed_test_vm(
        "https://summary-interactive.test/",
        r#"<!doctype html><details><summary>
          <textarea></textarea><img usemap><audio controls></audio>
          <video controls><span>fallback</span></video><embed><span>title</span>
        </summary></details>"#,
    );
    let result = vm
        .eval(
            r#"
        const details = document.querySelector("details");
        const summary = details.firstElementChild;
        const opened = [];
        let clicks = 0;
        summary.addEventListener("click", () => ++clicks);
        function click(selector, dispatch = false) {
          details.open = false;
          const target = summary.querySelector(selector);
          if (dispatch) {
            target.dispatchEvent(new MouseEvent("click", {bubbles: true}));
          } else {
            target.click();
          }
          if (details.open) opened.push(selector);
        }
        click("textarea");
        click("img", true);
        click("audio");
        click("embed", true);
        const video = summary.querySelector("video");
        video.addEventListener("click", () => video.removeAttribute("controls"), {once: true});
        click("video span");
        click("video span", true);
        summary.querySelector("img").removeAttribute("usemap");
        click("img");
        click("summary > span", true);
        [clicks, ...opened].join("|");
        "#,
        )
        .unwrap();
    assert_eq!(result, "8|video span|img|summary > span");
}

#[tokio::test]
async fn summary_activation_toggles_details_and_queues_toggle_event() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://summary-activation.test/",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const details = document.createElement('details');
  const summary = document.createElement('summary');
  details.append(summary);
  body.append(details);
  globalThis.__detailsToggleEvents = [];
  details.addEventListener('toggle', event => {
    __detailsToggleEvents.push(
      `${event.oldState}:${event.newState}:${event.source === null}`
    );
  });
  summary.click();
  return `${details.open}:${__detailsToggleEvents.length}`;
})()
"#,
        )
        .expect("summary activation setup should evaluate");
    assert_eq!(result, "true:0");

    assert!(!vm.has_ready_timeout());
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .expect("details toggle event task should advance")
    );

    let result = vm
        .eval("globalThis.__detailsToggleEvents.join('|')")
        .expect("details toggle event result should evaluate");
    assert_eq!(result, "closed:open:true");
}

#[cfg(feature = "devtools")]
#[test]
fn pointer_click_enters_shadow_root_for_label_activation() {
    const LABEL_HIT_X: f64 = 10.0;
    // Chromium's checkbox UA margin places the following label at y=31 for
    // this fixture. Hit inside the label rather than the intervening margin.
    const LABEL_HIT_Y: f64 = 35.0;

    let mut vm = new_rendered_test_vm(
        "https://shadow-label-click.test/path/index.html",
        r#"<html><body><div id="host" class="h-screen"></div></body></html>"#,
    );
    vm.eval(
        r#"
const root = document.getElementById('host').attachShadow({ mode: 'open' });
const input = document.createElement('input');
input.id = 'target';
input.type = 'checkbox';
input.style.cssText = 'display:block;width:20px;height:20px';
root.appendChild(input);
const label = document.createElement('label');
label.htmlFor = 'target';
label.textContent = 'Shadow label';
label.style.cssText = 'display:block;width:120px;height:30px';
root.appendChild(label);
"#,
    )
    .expect("shadow label setup should evaluate");

    vm.publish_layout_for_test()
        .expect("publish geometry before coordinate input");

    vm.dispatch_mouse_event_at_point(LABEL_HIT_X, LABEL_HIT_Y, "mousedown", 0, None, 0.0, 0.0)
        .expect("shadow label mousedown should dispatch");
    let outcome = vm
        .dispatch_mouse_event_at_point(LABEL_HIT_X, LABEL_HIT_Y, "mouseup", 0, None, 0.0, 0.0)
        .expect("shadow label mouseup should dispatch");

    assert!(outcome.handled);
    let checked = vm
        .eval("document.getElementById('host').shadowRoot.getElementById('target').checked")
        .expect("shadow checkbox state should evaluate");
    assert_eq!(checked, "true");
}

#[tokio::test]
async fn submit_button_click_queues_pending_top_level_location_navigation() {
    for target in ["", "_self", "_SeLf"] {
        for activated in [false, true] {
            let mut vm = new_storage_page_task_executor_test_vm(
                "https://form-submit-navigation.test/path/index.html",
            );

            vm.eval(&format!("globalThis.targetKeyword = {target:?}"))
                .expect("target keyword should be set");
            if activated {
                vm._context_host
                    .borrow_mut()
                    .notify_user_activation(crate::native_bridge::OwnerDispatchScope::Top);
            }
            vm.eval(
                r#"
        (() => {
          if (!document.documentElement) {
            document.appendChild(document.createElement('html'));
          }
          if (!document.body) {
            document.documentElement.appendChild(document.createElement('body'));
          }
          const form = document.createElement('form');
          form.action = '/submit?from=form';
          form.target = globalThis.targetKeyword;
          const input = document.createElement('input');
          input.type = 'hidden';
          input.name = 'from';
          input.value = 'form';
          const button = document.createElement('button');
          button.type = 'submit';
          form.appendChild(input);
          form.appendChild(button);
          document.body.appendChild(form);
          button.click();
        })()
        "#,
            )
            .expect("submit button click should execute");

            assert!(
                vm.run_one_dom_manipulation_body_for_test(
                    crate::runtime::PageDomManipulationTestFamily::FormNavigation,
                )
                .await
                .unwrap()
            );
            let pending = vm
                .take_pending_location_navigation_with_seed()
                .expect("submit button click should queue a pending location navigation");
            assert_eq!(
                pending.url.as_str(),
                "https://form-submit-navigation.test/submit?from=form"
            );
            let seed = pending
                .entry_seed
                .expect("script submission should retain its history decision");
            let activation = seed
                .activation
                .as_ref()
                .expect("form navigation activation");
            let from = activation.from.as_ref().expect("previous document entry");
            assert_eq!(activation.navigation_type.as_deref(), Some("replace"));
            assert_eq!(seed.current_index, from.history_index);
            assert_eq!(activation.entry.url, pending.url.as_str());
            assert_eq!(
                from.url,
                "https://form-submit-navigation.test/path/index.html"
            );
            assert!(!seed.entries.iter().any(|entry| entry.url == from.url));
        }
    }
}

#[cfg(feature = "devtools")]
#[tokio::test]
async fn enter_implicitly_submits_single_search_input_without_a_submit_button() {
    let loader = static_http_loader([]);
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://implicit-search-submit.test/",
        r#"<html><body>
            <form action="/search">
              <button type="button">toggle</button>
              <input id="query" name="q" type="search" value="Nvidia RTX 4090">
            </form>
        </body></html>"#,
        &loader,
    );
    vm.eval(
        r#"
window.__submitterWasNull = false;
document.querySelector('form').addEventListener('submit', event => {
  window.__submitterWasNull = event.submitter === null;
});
document.getElementById('query').focus();
"#,
    )
    .expect("implicit submission fixture should initialize");

    let outcome = vm
        .dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter keydown should dispatch");

    assert!(outcome.handled);
    assert!(!outcome.triggered_top_level_navigation);
    assert_eq!(
        vm.eval("String(window.__submitterWasNull)")
            .expect("submitter state should evaluate"),
        "true"
    );
    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );
    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("implicit submission should queue a location navigation");
    assert_eq!(
        pending.url.as_str(),
        "https://implicit-search-submit.test/search?q=Nvidia+RTX+4090"
    );
}

#[test]
fn default_submit_button_tracks_form_ownership_and_submission_type() {
    let mut vm = new_parsed_test_vm(
        "https://default-submit-button.test/",
        r#"<!doctype html>
        <input id="image" type="image" form="other">
        <form id="owner">
          <select><button id="picker">Choose</button><option>Item</option></select>
          <button id="command" command="--run"></button>
          <button id="target" commandfor="owner"></button>
          <button id="submit" disabled></button>
          <input id="next" type="submit">
        </form>
        <form id="other"><button id="last"></button></form>"#,
    );
    let result = vm
        .eval(
            r#"
      const defaults = () => [...document.querySelectorAll('button:default, input:default')]
        .map(button => button.id).join(',');
      const submit = document.querySelector('#submit');
      const picker = document.querySelector('#picker');
      const image = document.querySelector('#image');
      const states = [defaults()];
      image.setAttribute('form', 'owner');
      states.push(defaults());
      image.removeAttribute('form');
      submit.setAttribute('form', 'other');
      states.push(defaults());
      submit.setAttribute('form', '');
      states.push(defaults());
      document.querySelector('#command').type = 'submit';
      states.push(defaults());
      document.querySelector('#command').before(picker);
      states.push(defaults());
      document.querySelector('select').prepend(picker);
      document.querySelector('#command').type = 'reset';
      document.querySelector('#target').removeAttribute('commandfor');
      states.push(defaults());
      states.join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "image,submit|image,last|submit,next|next,last|command,last|picker,last|target,last"
    );
}

#[test]
fn default_submit_button_tracks_reassociated_controls_in_stylesheets() {
    let mut vm = new_parsed_test_vm(
        "https://default-submit-button-owner.test/",
        r#"<!doctype html>
        <style>button { color: red } button:default { color: green }</style>
        <form id="a"><button id="first"></button><button id="second"></button></form>
        <form id="b"><button id="third"></button></form>"#,
    );
    let result = vm
        .eval(
            r#"
      const buttons = Array.from(document.querySelectorAll('button'));
      const [first, second, third] = buttons;
      const check = () => buttons.filter(b => getComputedStyle(b).color === 'rgb(0, 128, 0)')
        .map(b => b.id).join(',');
      const states = [check()];
      const other = third.form;
      first.setAttribute('form', 'b');
      states.push(check());
      other.id = 'renamed';
      states.push(check());
      other.id = 'b';
      states.push(check());
      other.remove();
      states.push(check());
      document.body.append(other);
      states.push(check());
      first.setAttribute('form', '');
      states.push(check());
      first.removeAttribute('form');
      states.push(check());
      second.before(third);
      states.push(check());
      first.remove();
      states.push(check());
      third.before(first);
      states.push(check());
      states.join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "first,third|first,second|second,third|first,second|second|first,second|",
            "second,third|first,third|first|third|first"
        )
    );
}

#[test]
fn default_submit_button_tracks_style_changes_on_both_controls() {
    let mut vm = new_parsed_test_vm(
        "https://default-submit-button-style.test/",
        r#"<!doctype html>
        <style>
          button, input { color: red }
          :default { color: green }
          form:has(button:default) { color: blue }
        </style>
        <form><button>Go</button><input type="submit"></form>"#,
    );
    let result = vm
        .eval(
            r#"
      const button = document.querySelector('button');
      const input = document.querySelector('input');
      const form = document.querySelector('form');
      const check = () => [
        button.matches(':default'), input.matches(':default'),
        getComputedStyle(button).color === 'rgb(0, 128, 0)',
        getComputedStyle(input).color === 'rgb(0, 128, 0)',
        getComputedStyle(form).color === 'rgb(0, 0, 255)'
      ].map(Number).join('');
      const states = [check()];
      button.setAttribute('command', '--run');
      states.push(check());
      button.type = 'submit';
      states.push(check());
      button.removeAttribute('type');
      states.push(check());
      button.removeAttribute('command');
      states.push(check());
      button.setAttribute('commandfor', '');
      states.push(check());
      button.removeAttribute('commandfor');
      states.push(check());
      button.type = 'reset';
      states.push(check());
      button.type = ' reset ';
      states.push(check());
      states.join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "10101|01010|10101|01010|10101|01010|10101|01010|10101"
    );
}

#[cfg(feature = "devtools")]
#[tokio::test]
async fn enter_implicitly_clicks_the_default_submit_button() {
    let loader = static_http_loader([]);
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://implicit-default-button.test/",
        r#"<html><body>
            <form action="/search">
              <input id="query" name="q" type="search" value="moli">
              <button id="submitter" type="submit" name="source" value="header">Search</button>
            </form>
        </body></html>"#,
        &loader,
    );
    vm.eval(
        r#"
window.__events = [];
const submitter = document.getElementById('submitter');
submitter.addEventListener('click', event => {
  __events.push(`click:${event.detail}`);
});
document.querySelector('form').addEventListener('submit', event => {
  __events.push(`submit:${event.submitter === submitter}`);
});
document.getElementById('query').focus();
"#,
    )
    .expect("default submit button fixture should initialize");

    let outcome = vm
        .dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter keydown should dispatch");

    assert!(outcome.handled);
    assert!(!outcome.triggered_top_level_navigation);
    assert_eq!(
        vm.eval("`${__events.join('|')}|focus:${document.activeElement.id}`")
            .expect("implicit activation events should evaluate"),
        "click:0|submit:true|focus:query"
    );
    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );
    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("default submit button should queue a location navigation");
    assert_eq!(
        pending.url.as_str(),
        "https://implicit-default-button.test/search?q=moli&source=header"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn non_text_inputs_can_activate_the_default_button_without_blocking_implicit_submission() {
    let mut vm = new_parsed_test_vm(
        "https://implicit-input-types.test/",
        r#"<!doctype html><form><input id="query"><input id="other"><button id="go">Go</button></form>"#,
    );
    vm.eval(
        r#"
        const form = document.querySelector("form");
        const query = document.getElementById("query");
        const other = document.getElementById("other");
        const go = document.getElementById("go");
        const events = [];
        form.onbeforeinput = e => events.push("beforeinput:" + e.target.id);
        form.onclick = e => events.push("click:" + e.target.id);
        form.onsubmit = e => {
          e.preventDefault();
          events.push("submit:" + (e.submitter ? e.submitter.id : "none"));
        };
        function prepare(type, target, withButton) {
          other.type = type;
          if (withButton) form.append(go);
          else go.remove();
          target.focus();
          events.length = 0;
        }
    "#,
    )
    .unwrap();

    for kind in [
        "date",
        "month",
        "week",
        "time",
        "datetime-local",
        "checkbox",
        "radio",
        "range",
    ] {
        for (target, button, expected) in [
            ("query", false, "beforeinput:query,submit:none"),
            ("other", false, ""),
            ("other", true, "click:go,submit:go"),
        ] {
            vm.eval(&format!("prepare('{kind}', {target}, {button})"))
                .unwrap();
            vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
                .unwrap();
            assert_eq!(
                vm.eval("events.join()").unwrap(),
                expected,
                "{kind} {target} {button}"
            );
        }
    }

    vm.eval("prepare('text', query, true); query.onbeforeinput = () => { query.type = 'date' }")
        .unwrap();
    vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .unwrap();
    assert_eq!(vm.eval("events.join()").unwrap(), "beforeinput:query");
}

#[cfg(feature = "devtools")]
#[test]
fn enter_does_not_implicitly_submit_multiple_blocking_inputs_without_a_submit_button() {
    let mut vm = new_parsed_test_vm(
        "https://implicit-multiple-inputs.test/",
        r#"<html><body>
            <form action="/search">
              <input id="query" name="q" type="search" value="moli">
              <input name="scope" type="text" value="all">
            </form>
        </body></html>"#,
    );
    vm.eval(
        r#"
window.__submitCount = 0;
document.querySelector('form').addEventListener('submit', () => __submitCount++);
document.getElementById('query').focus();
"#,
    )
    .expect("multiple blocker fixture should initialize");

    let outcome = vm
        .dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter keydown should dispatch");

    assert!(outcome.handled);
    assert!(!outcome.triggered_top_level_navigation);
    assert_eq!(
        vm.eval("String(window.__submitCount)")
            .expect("submit count should evaluate"),
        "0"
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[test]
fn canceling_an_implicit_submit_event_prevents_navigation() {
    let mut vm = new_parsed_test_vm(
        "https://implicit-canceled-submit.test/",
        r#"<html><body>
            <form action="/search">
              <input id="query" name="q" type="search" value="moli">
            </form>
        </body></html>"#,
    );
    vm.eval(
        r#"
window.__submitCount = 0;
document.querySelector('form').addEventListener('submit', event => {
  __submitCount++;
  event.preventDefault();
});
document.getElementById('query').focus();
"#,
    )
    .expect("canceled implicit submission fixture should initialize");

    let outcome = vm
        .dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter keydown should dispatch");

    assert!(outcome.handled);
    assert!(!outcome.triggered_top_level_navigation);
    assert_eq!(
        vm.eval("String(window.__submitCount)")
            .expect("submit count should evaluate"),
        "1"
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[test]
fn disabled_default_submit_button_suppresses_implicit_submission() {
    let mut vm = new_parsed_test_vm(
        "https://implicit-disabled-default.test/",
        r#"<html><body><form action="/search">
            <input id="query" name="q" type="search" value="moli">
            <button id="disabled" type="submit" disabled>Disabled</button>
            <button id="second" type="submit">Second</button>
        </form></body></html>"#,
    );
    vm.eval(
        r#"
window.__events = [];
for (const id of ['disabled', 'second']) {
  document.getElementById(id).addEventListener('click', () => __events.push(`click:${id}`));
}
document.querySelector('form').addEventListener('submit', () => __events.push('submit'));
document.getElementById('query').focus();
"#,
    )
    .expect("disabled default button fixture should initialize");

    vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter keydown should dispatch");

    assert_eq!(
        vm.eval("`${__events.join('|')}|focus:${document.activeElement.id}`")
            .expect("disabled default state should evaluate"),
        "|focus:query"
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[test]
fn external_form_owned_submit_button_participates_in_document_tree_order() {
    let mut vm = new_parsed_test_vm(
        "https://implicit-external-default.test/",
        r#"<html><body>
            <button id="external" type="submit" form="search">External</button>
            <form id="search">
              <input id="query" name="q" type="search" value="moli">
              <button id="inside" type="submit">Inside</button>
            </form>
        </body></html>"#,
    );
    vm.eval(
        r#"
window.__events = [];
for (const id of ['external', 'inside']) {
  document.getElementById(id).addEventListener('click', event => {
    __events.push(`click:${id}:${event.detail}:${event.isTrusted}`);
  });
}
document.getElementById('search').addEventListener('submit', event => {
  __events.push(`submit:${event.submitter.id}`);
  event.preventDefault();
});
document.getElementById('query').focus();
"#,
    )
    .expect("external default button fixture should initialize");

    vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter keydown should dispatch");

    assert_eq!(
        vm.eval("`${__events.join('|')}|focus:${document.activeElement.id}`")
            .expect("external default state should evaluate"),
        "click:external:0:true|submit:external|focus:query"
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[tokio::test]
async fn image_input_is_the_default_submit_button_and_serializes_click_coordinates() {
    let loader = static_http_loader([]);
    let mut vm = new_parsed_page_task_executor_test_vm(
        "https://implicit-image-default.test/",
        r#"<html><body><form action="/search">
            <input id="query" name="q" type="search" value="moli">
            <input id="image" name="photo" type="image" style="width:20px;height:20px">
            <button id="second" name="wrong" value="yes" type="submit">Second</button>
        </form></body></html>"#,
        &loader,
    );
    vm.eval(
        r#"
window.__events = [];
document.getElementById('image').addEventListener('click', event => {
  __events.push(`click:image:${event.detail}:${event.isTrusted}`);
});
document.querySelector('form').addEventListener('submit', event => {
  __events.push(`submit:${event.submitter.id}`);
});
document.getElementById('query').focus();
"#,
    )
    .expect("image default button fixture should initialize");

    let outcome = vm
        .dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter keydown should dispatch");

    assert!(!outcome.triggered_top_level_navigation);
    assert_eq!(
        vm.eval("`${__events.join('|')}|focus:${document.activeElement.id}`")
            .expect("image default state should evaluate"),
        "click:image:0:true|submit:image|focus:query"
    );
    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );
    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("image default button should queue a location navigation");
    assert_eq!(
        pending.url.as_str(),
        "https://implicit-image-default.test/search?q=moli&photo.x=0&photo.y=0"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn raw_keydown_waits_for_the_character_phase_before_implicit_submission() {
    let mut vm = new_parsed_test_vm(
        "https://implicit-character-phase.test/",
        r#"<html><body><form><input id="query" type="search"></form></body></html>"#,
    );
    vm.eval(
        r#"
window.__events = [];
document.querySelector('form').addEventListener('submit', event => {
  __events.push('submit');
  event.preventDefault();
});
document.getElementById('query').focus();
"#,
    )
    .expect("character phase fixture should initialize");

    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .expect("raw Enter keydown should dispatch");
    assert_eq!(
        vm.eval("__events.join('|')")
            .expect("raw keydown event state should evaluate"),
        ""
    );

    vm.dispatch_key_event("keypress", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter character phase should dispatch");
    assert_eq!(
        vm.eval("__events.join('|')")
            .expect("character phase event state should evaluate"),
        "submit"
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[test]
fn canceling_keydown_or_keypress_prevents_implicit_submission() {
    for canceled_event in ["keydown", "keypress"] {
        let mut vm = new_parsed_test_vm(
            "https://implicit-canceled-key-event.test/",
            r#"<html><body><form><input id="query" type="search"></form></body></html>"#,
        );
        vm.eval(&format!(
            r#"
window.__submitCount = 0;
const query = document.getElementById('query');
query.addEventListener('{canceled_event}', event => event.preventDefault());
document.querySelector('form').addEventListener('submit', () => __submitCount++);
query.focus();
"#
        ))
        .expect("canceled key event fixture should initialize");

        vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
            .expect("Enter keydown should dispatch");

        assert_eq!(
            vm.eval("String(window.__submitCount)")
                .expect("submit count should evaluate"),
            "0",
            "canceling {canceled_event} must suppress implicit submission"
        );
        assert!(vm.take_pending_location_navigation_with_seed().is_none());
    }
}

#[cfg(feature = "devtools")]
#[test]
fn enter_beforeinput_precedes_implicit_submission_and_can_cancel_it() {
    for with_button in [false, true] {
        for (event_name, key, code) in [
            ("keydown", "Enter", "Enter"),
            ("keypress", "Enter", "Enter"),
            ("keypress", "", ""),
        ] {
            for cancel_beforeinput in [false, true] {
                let mut vm = new_parsed_test_vm(
                    "https://implicit-beforeinput.test/",
                    r#"<html><body><form>
                        <input id="query" name="q" value="moli">
                        <button id="submitter" type="submit">Search</button>
                    </form></body></html>"#,
                );
                vm.eval(&format!(
                    r#"
window.__events = [];
window.__beforeInput = null;
const query = document.getElementById('query');
const submitter = document.getElementById('submitter');
if (!{with_button}) submitter.remove();
for (const type of ['keydown', 'keypress', 'keyup', 'input']) {{
  query.addEventListener(type, () => __events.push(type));
}}
query.addEventListener('beforeinput', event => {{
  __events.push('beforeinput');
  __beforeInput = [event instanceof InputEvent, event.target === query,
    event.inputType, event.data, event.bubbles, event.cancelable,
    event.composed, event.isTrusted];
  if ({cancel_beforeinput}) event.preventDefault();
}});
submitter.addEventListener('click', () => __events.push('click'));
document.querySelector('form').addEventListener('submit', event => {{
  __events.push('submit');
  event.preventDefault();
}});
query.focus();
"#
                ))
                .expect("implicit beforeinput fixture should initialize");

                let outcome = vm
                    .dispatch_key_event(event_name, key, code, "\r", 0, false, true)
                    .expect("Enter character phase should dispatch");
                vm.dispatch_key_event("keyup", "Enter", "Enter", "", 0, false, false)
                    .expect("Enter keyup should dispatch");

                let mut expected = Vec::new();
                if event_name == "keydown" {
                    expected.push("keydown");
                }
                expected.extend(["keypress", "beforeinput"]);
                if !cancel_beforeinput {
                    if with_button {
                        expected.push("click");
                    }
                    expected.push("submit");
                }
                expected.push("keyup");
                assert_eq!(
                    vm.eval("__events.join('|')")
                        .expect("implicit beforeinput event order should evaluate"),
                    expected.join("|"),
                    "with_button={with_button}, event_name={event_name}, key={key:?}, cancel_beforeinput={cancel_beforeinput}"
                );
                assert_eq!(
                    vm.eval("JSON.stringify(__beforeInput)")
                        .expect("Enter beforeinput properties should evaluate"),
                    r#"[true,true,"insertLineBreak",null,true,true,true,true]"#
                );
                assert_eq!(
                    vm.eval("query.value")
                        .expect("input value should remain unchanged"),
                    "moli"
                );
                assert!(!outcome.triggered_top_level_navigation);
                assert!(vm.take_pending_location_navigation_with_seed().is_none());
            }
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn canceled_raw_keydown_suppresses_only_its_following_implicit_submit_char_phase() {
    let mut vm = new_parsed_test_vm(
        "https://implicit-canceled-raw-keydown.test/",
        r#"<html><body><form><input id="query" type="search"></form></body></html>"#,
    );
    vm.eval(
        r#"
window.__cancelKeydown = true;
window.__submitCount = 0;
const query = document.getElementById('query');
query.addEventListener('keydown', event => {
  if (__cancelKeydown) event.preventDefault();
});
document.querySelector('form').addEventListener('submit', event => {
  __submitCount++;
  event.preventDefault();
});
query.focus();
"#,
    )
    .expect("canceled raw keydown fixture should initialize");

    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .expect("canceled raw Enter keydown should dispatch");
    vm.dispatch_key_event("keypress", "", "", "\r", 0, false, true)
        .expect("suppressed Enter character phase should settle");
    assert_eq!(
        vm.eval("String(window.__submitCount)")
            .expect("suppressed submit count should evaluate"),
        "0"
    );

    vm.eval("window.__cancelKeydown = false")
        .expect("keydown cancellation should disable");
    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .expect("allowed raw Enter keydown should dispatch");
    vm.dispatch_key_event("keypress", "", "", "\r", 0, false, true)
        .expect("allowed Enter character phase should dispatch");
    assert_eq!(
        vm.eval("String(window.__submitCount)")
            .expect("allowed submit count should evaluate"),
        "1"
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[test]
fn implicit_submission_runs_constraint_validation() {
    let mut vm = new_parsed_test_vm(
        "https://implicit-constraint-validation.test/",
        r#"<html><body><form action="/search">
            <input id="query" name="q" type="search" required>
            <button id="submitter" type="submit">Search</button>
        </form></body></html>"#,
    );
    vm.eval(
        r#"
window.__events = [];
document.getElementById('submitter').addEventListener('click', () => __events.push('click'));
document.getElementById('query').addEventListener('invalid', () => __events.push('invalid'));
document.querySelector('form').addEventListener('submit', () => __events.push('submit'));
document.getElementById('query').focus();
"#,
    )
    .expect("constraint validation fixture should initialize");

    vm.dispatch_key_event("keydown", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter keydown should dispatch");

    assert_eq!(
        vm.eval("__events.join('|')")
            .expect("constraint validation events should evaluate"),
        "click|invalid"
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[test]
fn textarea_enter_inserts_one_newline_during_the_character_phase_without_submitting() {
    let mut vm = new_parsed_test_vm(
        "https://textarea-enter-character-phase.test/",
        r#"<html><body><form><textarea id="editor">x</textarea></form></body></html>"#,
    );
    vm.eval(
        r#"
window.__submitCount = 0;
document.querySelector('form').addEventListener('submit', () => __submitCount++);
const editor = document.getElementById('editor');
editor.focus();
editor.setSelectionRange(1, 1);
"#,
    )
    .expect("textarea Enter fixture should initialize");

    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .expect("raw Enter keydown should dispatch");
    assert_eq!(
        vm.eval("document.getElementById('editor').value")
            .expect("textarea value after raw keydown should evaluate"),
        "x"
    );

    vm.dispatch_key_event("keypress", "Enter", "Enter", "\r", 0, false, true)
        .expect("Enter character phase should dispatch");
    assert_eq!(
        vm.eval("`${document.getElementById('editor').value}|${__submitCount}`")
            .expect("textarea character phase state should evaluate"),
        "x\n|0"
    );
    assert!(vm.take_pending_location_navigation_with_seed().is_none());
}

#[cfg(feature = "devtools")]
#[test]
fn carriage_return_in_character_text_preserves_text_without_implicit_submission() {
    for (control, expected_value) in [
        (r#"<input id="editor">"#, "a b"),
        (r#"<textarea id="editor"></textarea>"#, "a\nb"),
    ] {
        for (event_name, key, code) in [
            ("keydown", "a", "KeyA"),
            ("keydown", "", ""),
            ("keypress", "a", ""),
            ("keypress", "", ""),
        ] {
            for text in ["a\rb", "a\r\nb"] {
                let mut vm = new_parsed_test_vm(
                    "https://carriage-return-character-text.test/",
                    &format!(
                        r#"<html><body><form>{control}
                            <button id="submitter" type="submit">Submit</button>
                        </form></body></html>"#
                    ),
                );
                vm.eval(
                    r#"
window.__events = [];
const editor = document.getElementById('editor');
for (const type of ['beforeinput', 'input']) {
  editor.addEventListener(type, () => __events.push(type));
}
document.getElementById('submitter').addEventListener('click', () => __events.push('click'));
document.querySelector('form').addEventListener('submit', event => {
  __events.push('submit');
  event.preventDefault();
});
editor.focus();
"#,
                )
                .expect("carriage return text fixture should initialize");

                let outcome = vm
                    .dispatch_key_event(event_name, key, code, text, 0, false, true)
                    .expect("character text should dispatch");

                assert_eq!(
                    vm.eval("editor.value")
                        .expect("control value should evaluate"),
                    expected_value,
                    "control={control}, event_name={event_name}, key={key:?}, text={text:?}"
                );
                assert_eq!(
                    vm.eval("__events.join('|')")
                        .expect("text insertion events should evaluate"),
                    "beforeinput|input"
                );
                assert!(!outcome.triggered_top_level_navigation);
                assert!(vm.take_pending_location_navigation_with_seed().is_none());
            }
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn standalone_carriage_return_character_preserves_enter_default_actions() {
    for (control, expected_value, expected_submit_count) in [
        (r#"<input id="editor">"#, "", 1),
        (r#"<textarea id="editor"></textarea>"#, "\n", 0),
    ] {
        let mut vm = new_parsed_test_vm(
            "https://standalone-carriage-return.test/",
            &format!(r#"<html><body><form>{control}</form></body></html>"#),
        );
        vm.eval(
            r#"
window.__submitCount = 0;
document.querySelector('form').addEventListener('submit', event => {
  __submitCount++;
  event.preventDefault();
});
document.getElementById('editor').focus();
"#,
        )
        .expect("standalone carriage return fixture should initialize");

        let outcome = vm
            .dispatch_key_event("keypress", "", "", "\r", 0, false, true)
            .expect("keyless Enter character phase should dispatch");

        assert_eq!(
            vm.eval("document.getElementById('editor').value")
                .expect("control value should evaluate"),
            expected_value,
            "control={control}"
        );
        assert_eq!(
            vm.eval("String(__submitCount)")
                .expect("submit count should evaluate"),
            expected_submit_count.to_string(),
            "control={control}"
        );
        assert!(!outcome.triggered_top_level_navigation);
        assert!(vm.take_pending_location_navigation_with_seed().is_none());
    }
}

#[test]
fn required_select_distinguishes_a_placeholder_from_other_empty_values() {
    let mut vm = new_parsed_test_vm(
        "https://required-select-empty-options.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const select = document.body.appendChild(document.createElement('select'));
  select.required = true;
  select.innerHTML = '<option value="">Pick</option><option value="">Empty</option>' +
    '<optgroup label="group"><option value="">Grouped</option></optgroup>';
  const missing = [];
  for (let index = 0; index < 3; ++index) {
    select.selectedIndex = index;
    missing.push(select.validity.valueMissing);
  }
  select.selectedIndex = 0;
  select.multiple = true;
  missing.push(select.validity.valueMissing);
  select.multiple = false;
  select.size = 2;
  missing.push(select.validity.valueMissing);
  return missing.join();
})()
"#,
        )
        .expect("distinguish empty option values from placeholder label options");
    assert_eq!(result, "true,false,false,false,false");
}

#[tokio::test]
async fn submitter_action_distinguishes_empty_override_from_missing_override() {
    let loader = static_http_loader([]);
    for (action, expected) in [
        ("", "/submit"),
        ("button.setAttribute('formaction', '')", "/dir/start"),
        ("button.formAction = 'next'", "/dir/next"),
        (
            "button.setAttributeNS('urn:test', 'x:formaction', 'other')",
            "/submit",
        ),
    ] {
        let mut vm = new_parsed_page_task_executor_test_vm(
            "https://form-action.test/dir/start",
            "<!doctype html><body>",
            &loader,
        );
        vm.eval(&format!(
            r#"
            const form = document.createElement('form');
            const button = form.appendChild(document.createElement('button'));
            form.action = '/submit';
            (document.body || document.documentElement).appendChild(form);
            {action};
            form.requestSubmit(button);
            'submitted'
        "#
        ))
        .unwrap();
        assert!(
            vm.run_one_dom_manipulation_body_for_test(
                crate::runtime::PageDomManipulationTestFamily::FormNavigation,
            )
            .await
            .unwrap()
        );
        let pending = vm
            .take_pending_location_navigation_with_seed()
            .expect("GET navigation");
        assert_eq!(pending.url.path(), expected, "{action}");
    }
}

#[tokio::test]
async fn empty_get_form_submit_replaces_existing_action_query() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://form-empty-get.test/path/index.html");

    vm.eval(
        r#"
(() => {
  if (!document.documentElement) {
    document.appendChild(document.createElement('html'));
  }
  if (!document.body) {
    document.documentElement.appendChild(document.createElement('body'));
  }
  const form = document.createElement('form');
  form.action = '/submit?debug=true';
  form.method = 'get';
  document.body.appendChild(form);
  form.submit();
})()
"#,
    )
    .expect("empty GET form submit should execute");

    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("empty GET form submit should queue a pending location navigation");
    assert_eq!(pending.url.as_str(), "https://form-empty-get.test/submit?");
}

#[test]
fn textarea_hard_wrap_applies_to_disconnected_form_entries() {
    let mut vm = new_storage_test_vm("https://textarea-disconnected-hard-wrap.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const form = document.createElement("form");
  const textarea = form.appendChild(document.createElement("textarea"));
  textarea.name = "value";
  textarea.wrap = "HaRd";
  textarea.cols = 2;
  textarea.value = "é🙂x";
  const data = new FormData(form);
  return JSON.stringify([textarea.value, data.get("value")]);
})()
"#,
        )
        .expect("disconnected form entries should apply textarea hard wrapping");
    assert_eq!(result, r#"["é🙂x","é🙂\nx"]"#);
}

#[tokio::test]
async fn textarea_hard_wrap_is_ascii_case_insensitive_in_form_entries() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://textarea-hard-wrap.test/path/index.html");

    let form_data_values = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const form = document.createElement('form');
  form.action = '/submit';
  const add = (name, wrap, cols, value) => {
    const textarea = document.createElement('textarea');
    textarea.name = name;
    textarea.setAttribute('wrap', wrap);
    textarea.setAttribute('cols', cols);
    textarea.value = value;
    form.append(textarea);
    return textarea;
  };
  const lower = add('lower', 'hard', '7', 'hello world');
  add('mixed', 'HaRd', '7', 'hello world');
  add('soft', 'SoFt', '7', 'hello world');
  add('invalid', 'ſoft', '7', 'hello world');
  add('existing', 'HARD', '3', 'ab\ncdef');
  body.append(form);
  const data = new FormData(form);
  const visible = value => value.replaceAll('\n', '<LF>');
  const result = [
    lower.value.includes('\n'),
    ...['lower', 'mixed', 'soft', 'invalid', 'existing'].map(name => visible(data.get(name)))
  ].join('|');
  form.submit();
  return result;
})()
"#,
        )
        .expect("textarea hard-wrap form submission should evaluate");

    assert_eq!(
        form_data_values,
        "false|hello w<LF>orld|hello w<LF>orld|hello world|hello world|ab<LF>cde<LF>f"
    );

    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );

    let pending = vm
        .take_pending_location_navigation_with_seed()
        .expect("textarea GET submission should queue a pending navigation");
    let values = pending
        .url
        .query_pairs()
        .into_owned()
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(
        values.get("lower").map(String::as_str),
        Some("hello w\r\norld")
    );
    assert_eq!(
        values.get("mixed").map(String::as_str),
        Some("hello w\r\norld")
    );
    assert_eq!(values.get("soft").map(String::as_str), Some("hello world"));
    assert_eq!(
        values.get("invalid").map(String::as_str),
        Some("hello world")
    );
    assert_eq!(
        values.get("existing").map(String::as_str),
        Some("ab\r\ncde\r\nf")
    );
}

#[tokio::test]
async fn get_form_submit_dispatches_cancelable_navigate_event_with_source_element() {
    let mut vm =
        new_storage_page_task_executor_test_vm("https://form-get-navigate.test/path/index.html");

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
  const form = document.createElement('form');
  form.action = '';
  document.body.appendChild(form);
  globalThis.getFormNavigateEvents = [];
  const seen = getFormNavigateEvents;
  navigation.onnavigate = event => {
    seen.push([
      event.navigationType,
      event.cancelable,
      event.canIntercept,
      event.hashChange,
      event.formData === null,
      event.sourceElement === form,
      event.destination.url
    ].join('|'));
    event.preventDefault();
  };
  form.submit();
  return seen.join(',');
})()
"#,
        )
        .expect("GET form submit navigate event probe should evaluate");

    assert_eq!(result, "");
    assert!(
        vm.run_one_dom_manipulation_body_for_test(
            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
        )
        .await
        .unwrap()
    );
    assert_eq!(
        vm.eval("getFormNavigateEvents.join(',')").unwrap(),
        "replace|true|true|false|true|true|https://form-get-navigate.test/path/index.html?"
    );
    assert!(
        vm.take_pending_location_navigation_with_seed().is_none(),
        "prevented GET form navigate event should not queue a location navigation"
    );
}

#[test]
fn selectedcontent_elements_have_a_distinct_html_interface_in_each_realm() {
    let mut vm = new_parsed_test_vm(
        "https://selectedcontent-html-interface.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const frame = document.body.appendChild(document.createElement('iframe'));
  const child = frame.contentWindow;
  if (HTMLSelectedContentElement === child.HTMLSelectedContentElement) return 'shared interface';
  for (const w of [window, child]) {
    const doc = w.document;
    const C = w.HTMLSelectedContentElement;
    if (Object.getPrototypeOf(C.prototype) !== w.HTMLElement.prototype) return 'prototype parent';
    const container = doc.createElement('div');
    container.innerHTML = '<selectedcontent></selectedcontent>';
    const parsed = container.firstChild;
    const detached = doc.implementation.createHTMLDocument();
    for (const node of [parsed, parsed.cloneNode(true), doc.createElement('SELECTEDCONTENT'),
                        detached.createElement('selectedcontent')]) {
      if (Object.getPrototypeOf(node) !== C.prototype) return 'wrong prototype';
    }
    if (doc.createElementNS('urn:other', 'selectedcontent') instanceof C) return 'namespace';
    try { new C(); return 'direct construction'; }
    catch (e) { if (!(e instanceof w.TypeError)) throw e; }
  }
  return 'ok';
})()
"##,
        )
        .expect("expose the HTMLSelectedContentElement interface");
    assert_eq!(result, "ok");
}

#[test]
fn pattern_validity_queries_and_validation_methods_have_distinct_invalid_event_behavior() {
    let mut vm = new_storage_page_task_executor_test_vm("https://pattern-pattern.test/");
    let result = vm
        .eval(
            r#"
document.body.innerHTML = '<iframe id=child></iframe>';
(() => {
  const child = document.getElementById('child').contentWindow;
  for (const owner of [window, child]) for (const callee of [window, child]) {
    const form = owner.document.createElement('form');
    const input = form.appendChild(owner.document.createElement('input'));
    let events = 0;
    input.addEventListener('invalid', event => { events++; event.preventDefault(); });
    for (const [pattern, value, mismatch] of [
      [String.raw`\d+`, '123', false], [String.raw`\d+`, 'abc123', true],
      [String.raw`\d+`, '123abc', true], [String.raw`\d+`, '', false],
      ['', 'x', true], ['', '', false], ['[', 'x', false], [null, 'x', false],
    ]) {
      if (pattern === null) input.removeAttribute('pattern');
      else input.pattern = pattern;
      input.value = value;
      events = 0;
      const proto = callee.HTMLInputElement.prototype;
      const state = Object.getOwnPropertyDescriptor(proto, 'validity').get.call(input);
      if (state.patternMismatch !== mismatch || state.valid === mismatch ||
          (input.validationMessage !== '') !== mismatch || events !== 0) throw Error('state ' + value);
      if (proto.checkValidity.call(input) === mismatch || proto.reportValidity.call(input) === mismatch ||
          callee.HTMLFormElement.prototype.checkValidity.call(form) === mismatch ||
          events !== (mismatch ? 3 : 0)) throw Error('invalid events ' + value);
    }
  }
  return true;
})()
"#,
        )
        .expect("pattern validity queries and validation methods have distinct invalid event behavior");
    assert_eq!(result, "true");
}
#[tokio::test]
async fn form_top_and_parent_targets_preserve_completed_document_history() {
    for target in ["_top", "_parent", "_ToP", "_PaReNt"] {
        let mut vm = new_storage_page_task_executor_test_vm(
            "https://form-target-navigation.test/path/index.html",
        );

        vm.eval(&format!(
            r#"
(() => {{
  if (!document.documentElement) {{
    document.appendChild(document.createElement('html'));
  }}
  if (!document.body) {{
    document.documentElement.appendChild(document.createElement('body'));
  }}
  const form = document.createElement('form');
  form.action = '/submit';
  form.target = '{target}';
  const input = document.createElement('input');
  input.type = 'hidden';
  input.name = 'target';
  input.value = '{target}';
  const button = document.createElement('button');
  button.type = 'submit';
  form.appendChild(input);
  form.appendChild(button);
  document.body.appendChild(form);
  button.click();
}})()
"#
        ))
        .expect("submit button click should execute");
        assert!(
            vm.run_one_dom_manipulation_body_for_test(
                crate::runtime::PageDomManipulationTestFamily::FormNavigation,
            )
            .await
            .unwrap()
        );

        let pending = vm
            .take_pending_location_navigation_with_seed()
            .expect("targeted form submit should queue a pending location navigation");
        assert_eq!(
            pending.url.as_str(),
            format!("https://form-target-navigation.test/submit?target={target}")
        );
        let seed = pending
            .entry_seed
            .expect("form navigation captures history handling");
        assert_eq!(
            seed.entries.len(),
            2,
            "{target} submission preserves the completed source document"
        );
    }
}
#[test]
fn form_elements_collection_exposes_named_item() {
    let mut vm = new_storage_test_vm("https://form-elements-named-item.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const form = document.createElement('form');
  form.id = 'f';
  const input = document.createElement('input');
  input.id = 'by-id';
  input.name = 'token';
  input.value = 'ok';
  form.appendChild(input);
  host.appendChild(form);
  const probe = callback => {
    try {
      return String(callback());
    } catch (error) {
      return 'throw:' + error.name;
    }
  };
  const elements = form.elements;
  const byName = elements.namedItem({ toString() { return 'token'; } });
  const byId = elements.namedItem('by-id');
  return [
    Object.prototype.toString.call(elements),
    typeof elements.namedItem,
    byName && byName.value,
    byId && byId.getAttribute('name'),
    probe(() => elements.namedItem()),
    probe(() => elements.namedItem(Symbol('name')))
  ].join('|');
})()
"#,
        )
        .expect("form elements collection namedItem should be available");

    assert_eq!(
        result,
        "[object HTMLFormControlsCollection]|function|ok|token|throw:TypeError|throw:TypeError"
    );
}

#[test]
fn collection_webidl_members_live_on_interface_prototypes() {
    let mut vm = new_storage_test_vm("https://collection-prototype-surface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const form = document.createElement('form');
  for (const [value, checked] of [['first', true], ['second', false]]) {
    const radio = document.createElement('input');
    radio.type = 'radio';
    radio.name = 'choice';
    radio.value = value;
    radio.checked = checked;
    form.appendChild(radio);
  }
  const select = document.createElement('select');
  select.innerHTML = '<option>one</option><option>two</option>';
  form.appendChild(select);
  host.appendChild(form);

  const options = select.options;
  const radios = form.elements.namedItem('choice');
  const htmlCollection = document.getElementsByTagName('form');
  const nodeList = document.querySelectorAll('form');
  const accessor = (prototype, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    return [
      descriptor.get.name,
      descriptor.get.length,
      descriptor.set && descriptor.set.name,
      descriptor.set && descriptor.set.length,
      descriptor.enumerable,
      descriptor.configurable
    ].join(':');
  };
  const method = (prototype, name) => {
    const descriptor = Object.getOwnPropertyDescriptor(prototype, name);
    return [
      descriptor.value.name,
      descriptor.value.length,
      descriptor.enumerable,
      descriptor.writable,
      descriptor.configurable
    ].join(':');
  };
  const optionsLength =
    Object.getOwnPropertyDescriptor(HTMLOptionsCollection.prototype, 'length');
  const htmlLength =
    Object.getOwnPropertyDescriptor(HTMLCollection.prototype, 'length');
  const nodeLength =
    Object.getOwnPropertyDescriptor(NodeList.prototype, 'length');
  const selectedIndex =
    Object.getOwnPropertyDescriptor(HTMLOptionsCollection.prototype, 'selectedIndex');
  const radioValue =
    Object.getOwnPropertyDescriptor(RadioNodeList.prototype, 'value');
  const probe = callback => {
    try {
      callback();
      return 'ok';
    } catch (error) {
      return error && error.name;
    }
  };
  selectedIndex.set.call(options, 1);
  radioValue.set.call(radios, 'second');

  return JSON.stringify({
    own: {
      htmlLength: Object.hasOwn(htmlCollection, 'length'),
      nodeLength: Object.hasOwn(nodeList, 'length'),
      optionsLength: Object.hasOwn(options, 'length'),
      optionsSelectedIndex: Object.hasOwn(options, 'selectedIndex'),
      optionsAdd: Object.hasOwn(options, 'add'),
      radioValue: Object.hasOwn(radios, 'value')
    },
    chains: [
      Object.getPrototypeOf(HTMLOptionsCollection.prototype) === HTMLCollection.prototype,
      Object.getPrototypeOf(RadioNodeList.prototype) === NodeList.prototype
    ],
    accessors: {
      htmlLength: accessor(HTMLCollection.prototype, 'length'),
      nodeLength: accessor(NodeList.prototype, 'length'),
      optionsLength: accessor(HTMLOptionsCollection.prototype, 'length'),
      selectedIndex: accessor(HTMLOptionsCollection.prototype, 'selectedIndex'),
      radioValue: accessor(RadioNodeList.prototype, 'value')
    },
    methods: {
      htmlItem: method(HTMLCollection.prototype, 'item'),
      namedItem: method(HTMLCollection.prototype, 'namedItem'),
      nodeItem: method(NodeList.prototype, 'item'),
      add: method(HTMLOptionsCollection.prototype, 'add'),
      remove: method(HTMLOptionsCollection.prototype, 'remove')
    },
    borrowed: [
      optionsLength.get.call(options),
      selectedIndex.get.call(options),
      radioValue.get.call(radios),
      radios[0].checked,
      radios[1].checked
    ],
    forged: [
      probe(() =>
        Object.getOwnPropertyDescriptor(HTMLCollection.prototype, 'length').get.call({})
      ),
      probe(() => selectedIndex.set.call({}, 0)),
      probe(() => radioValue.get.call({}))
    ],
    crossBrand: [
      probe(() => htmlLength.get.call(nodeList)),
      probe(() => nodeLength.get.call(htmlCollection)),
      probe(() => optionsLength.get.call(htmlCollection)),
      probe(() => radioValue.get.call(options)),
      probe(() => HTMLCollection.prototype.item.call(nodeList, 0)),
      probe(() => NodeList.prototype.item.call(htmlCollection, 0)),
      probe(() => HTMLCollection.prototype.namedItem.call(nodeList, 'choice')),
      probe(() => HTMLOptionsCollection.prototype.remove.call(htmlCollection, 0))
    ],
    tags: [
      Object.prototype.toString.call(options),
      Object.prototype.toString.call(radios)
    ]
  });
})()
"#,
        )
        .expect("collection prototype surface probe should evaluate");

    assert_eq!(
        result,
        r#"{"own":{"htmlLength":false,"nodeLength":false,"optionsLength":false,"optionsSelectedIndex":false,"optionsAdd":false,"radioValue":false},"chains":[true,true],"accessors":{"htmlLength":"get length:0:::true:true","nodeLength":"get length:0:::true:true","optionsLength":"get length:0:set length:1:true:true","selectedIndex":"get selectedIndex:0:set selectedIndex:1:true:true","radioValue":"get value:0:set value:1:true:true"},"methods":{"htmlItem":"item:1:true:true:true","namedItem":"namedItem:1:true:true:true","nodeItem":"item:1:true:true:true","add":"add:1:true:true:true","remove":"remove:1:true:true:true"},"borrowed":[2,1,"second",false,true],"forged":["TypeError","TypeError","TypeError"],"crossBrand":["TypeError","TypeError","TypeError","TypeError","TypeError","TypeError","TypeError","TypeError"],"tags":["[object HTMLOptionsCollection]","[object RadioNodeList]"]}"#
    );
}

#[test]
fn radio_node_list_value_uses_radio_state_and_preserves_it_on_a_miss() {
    let mut vm = new_storage_test_vm("https://radio-node-list-value.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const form = document.createElement('form');
  form.innerHTML = `
    <input type="checkbox" name="choice" value="checkbox" checked>
    <input id="first" type="radio" name="choice">
    <input id="second" type="radio" name="choice" value="second">
  `;
  host.appendChild(form);
  const list = form.elements.namedItem('choice');
  const first = document.getElementById('first');
  const second = document.getElementById('second');
  const values = [
    Object.prototype.toString.call(list),
    list.value
  ];
  second.checked = true;
  values.push(list.value);
  first.checked = true;
  values.push(list.value, String(second.checked));
  first.value = 'first';
  values.push(list.value, first.getAttribute('value'));
  list.value = 'second';
  values.push(list.value, String(first.checked), String(second.checked));
  list.value = 'missing';
  values.push(list.value, String(second.checked));
  first.removeAttribute('value');
  list.value = 'on';
  values.push(list.value, String(first.checked), String(second.checked));
  return values.join('|');
})()
"#,
        )
        .expect("RadioNodeList value semantics should evaluate");

    assert_eq!(
        result,
        "[object RadioNodeList]||second|on|false|first|first|second|false|true|second|true|on|true|false"
    );
}

#[test]
fn disconnected_radio_groups_follow_tree_roots_and_form_owners() {
    let mut vm = new_storage_test_vm("https://disconnected-radio-groups.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const makeRadio = (name, { checked = false, required = false } = {}) => {
    const radio = document.createElement('input');
    radio.type = 'radio';
    radio.name = name;
    radio.checked = checked;
    radio.required = required;
    return radio;
  };

  const container = document.createElement('div');
  const required = makeRadio('detached', { required: true });
  const checked = makeRadio('detached', { checked: true });
  container.append(required, checked);
  const detachedValid = !required.validity.valueMissing;
  required.checked = true;
  const detachedSelection = `${required.checked}:${checked.checked}`;

  const rootRadio = makeRadio('root', { required: true });
  const childRadio = makeRadio('root', { checked: true });
  rootRadio.appendChild(childRadio);
  const rootValid = !rootRadio.validity.valueMissing;
  rootRadio.checked = true;
  const rootSelection = `${rootRadio.checked}:${childRadio.checked}`;

  const fragment = document.createDocumentFragment();
  const fragmentRequired = makeRadio('fragment', { required: true });
  const fragmentChecked = makeRadio('fragment', { checked: true });
  fragment.append(fragmentRequired, fragmentChecked);
  const fragmentValid = !fragmentRequired.validity.valueMissing;

  const unnamed = makeRadio('', { required: true });
  const unnamedValid = !unnamed.validity.valueMissing;

  const loose = document.createElement('div');
  const looseFirst = makeRadio('loose', { checked: true });
  const looseSecond = makeRadio('loose', { checked: true });
  loose.append(looseFirst, looseSecond);

  const form = document.createElement('form');
  const formFirst = makeRadio('owned', { checked: true });
  const formSecond = makeRadio('owned', { checked: true });
  form.append(formFirst, formSecond);

  return [
    detachedValid,
    detachedSelection,
    rootValid,
    rootSelection,
    fragmentValid,
    unnamedValid,
    `${looseFirst.checked}:${looseSecond.checked}`,
    `${formFirst.checked}:${formSecond.checked}`
  ].join('|');
})()
"#,
        )
        .expect("disconnected radio group probe should evaluate");

    assert_eq!(
        result,
        "true|true:false|true|true:false|true|true|true:true|false:true"
    );
}

#[tokio::test]
async fn native_form_keywords_resolve_from_owner_for_get_and_post() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for depth in 0usize..=2 {
        for target in ["_self", "_PARENT", "_top"] {
            for method in ["get", "post"] {
                for api in ["submit", "requestSubmit"] {
                    let mut vm = crate::runtime::PageVmTaskExecutorTestHarness::new(
                        Url::parse("https://form-target.test/source").expect("form source URL"),
                        &loader,
                    );
                    vm.eval(&format!(r#"
                        (() => {{
                            let source=document;
                            for(let i=0;i<{depth};i++) {{
                                const frame=source.createElement('iframe');
                                (source.body||source.documentElement||source).appendChild(frame);
                                frame.srcdoc='<body></body>';
                                source=frame.contentDocument;
                            }}
                            const form=source.createElement('form');
                            form.method={method:?};form.target={target:?};
                            form.action='https://form-target.test/submitted';
                            const input=source.createElement('input');input.name='value';input.value='b';
                            form.appendChild(input);source.body.appendChild(form);
                            HTMLFormElement.prototype[{api:?}].call(form);
                        }})()
                    "#)).expect("cross-realm native form submission");
                    assert!(vm.take_pending_location_navigation_with_seed().is_none());
                    assert!(
                        vm.run_one_dom_manipulation_body_for_test(
                            crate::runtime::PageDomManipulationTestFamily::FormNavigation,
                        )
                        .await
                        .expect("planned form navigation body")
                    );
                    let expected_depth = match target {
                        "_top" => 0,
                        "_PARENT" => depth.saturating_sub(1),
                        _ => depth,
                    };
                    let expected_url = if method == "get" {
                        "https://form-target.test/submitted?value=b"
                    } else {
                        "https://form-target.test/submitted"
                    };
                    let description =
                        format!("depth={depth} target={target} method={method} api={api}");
                    let root_pending = vm.take_pending_location_navigation_with_seed();
                    if expected_depth == 0 {
                        let pending = root_pending.expect(&description);
                        assert_eq!(pending.url.as_str(), expected_url, "{description}");
                        assert_eq!(
                            pending.request_method,
                            method.to_ascii_uppercase(),
                            "{description}"
                        );
                        assert_eq!(
                            pending.request_body.as_deref(),
                            (method == "post").then_some(&b"value=b"[..]),
                            "{description}"
                        );
                    } else {
                        assert!(
                            root_pending.is_none(),
                            "{description}: must retain top document"
                        );
                    }
                    let mut parent_handle = None;
                    for index in 0..depth {
                        let host = vm._context_host.borrow();
                        let handle = parent_handle
                            .map_or_else(
                                || host.child_browsing_context_handle_by_index(0),
                                |parent| {
                                    host.child_browsing_context_child_frame_handles(parent)
                                        .first()
                                        .copied()
                                },
                            )
                            .expect(&description);
                        parent_handle = Some(handle);
                        let pending =
                            host.child_browsing_context_pending_live_navigation_for_test(handle);
                        if expected_depth != index + 1 {
                            assert!(
                                pending.is_none(),
                                "{description}: unexpected frame {index} navigation: {pending:?}"
                            );
                            continue;
                        }
                        use crate::native_bridge::ChildBrowsingContextBootstrap;
                        match pending.expect(&description) {
                            ChildBrowsingContextBootstrap::Url(url) if method == "get" => {
                                assert_eq!(url.as_str(), expected_url, "{description}")
                            }
                            ChildBrowsingContextBootstrap::Request(request) => {
                                assert_eq!(request.url.as_str(), expected_url, "{description}");
                                assert_eq!(
                                    request.method,
                                    method.to_ascii_uppercase(),
                                    "{description}"
                                );
                                assert_eq!(
                                    request.body.as_deref(),
                                    (method == "post").then_some(&b"value=b"[..]),
                                    "{description}"
                                );
                                if method == "post" {
                                    assert_eq!(
                                        request.request_headers,
                                        vec![(
                                            "Content-Type".into(),
                                            "application/x-www-form-urlencoded".into()
                                        )],
                                        "{description}"
                                    );
                                }
                            }
                            other => panic!("{description}: unexpected request {other:?}"),
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn input_length_checked_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-input-length-checked-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["input", "checked", "defaultChecked", "", "", false, true], ["input", "size", "size", "12", "7", 20, 7], ["input", "maxlength", "maxLength", "12", "7", -1, 7], ["input", "minlength", "minLength", "12", "7", -1, 7]]) {
    const element = document.createElement(tag);
    if (element[property] !== initial) return false;
    element.setAttributeNS(namespace, attribute, foreignValue);
    if (element[property] !== initial || element.getAttribute(attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' observed the foreign attribute');
    }
    element.setAttributeNS(null, attribute, nativeValue);
    if (element[property] !== expected || element.getAttributeNS(namespace, attribute) !== foreignValue) {
      throw new Error(tag + '.' + property + ' did not reflect the native attribute');
    }
  }
  return true;
})()
"#,
        )
        .expect("attribute reflection should evaluate");
    assert_eq!(result, "true");
}

#[test]
fn required_select_recomputes_wrapped_placeholder_after_group_moves() {
    let mut vm = new_storage_html_test_vm("https://select-placeholder-group.test/");
    let result = vm.eval(r##"
        (() => {
            const select = document.createElement('select');
            select.required = true;
            select.innerHTML = '<div><option value="" selected>Choose</option><option>Ready</option></div>';
            document.body.append(select);
            const [placeholder, ready] = select.options;
            const wrapper = placeholder.parentElement;
            if (!select.validity.valueMissing) return 'wrapped placeholder';
            ready.selected = true;
            if (!select.checkValidity()) return 'nonempty option';
            placeholder.selected = true;
            const group = document.createElement('optgroup');
            select.prepend(group);
            group.append(wrapper);
            if (!placeholder.selected || !select.checkValidity()) return 'grouped option';
            select.prepend(wrapper);
            if (!select.validity.valueMissing) return 'restored placeholder';
            select.size = 2;
            if (!select.checkValidity()) return 'listbox';
            select.size = 1;
            wrapper.prepend(ready);
            if (!placeholder.selected || !select.checkValidity()) return 'second empty option';
            wrapper.prepend(placeholder);
            if (!select.validity.valueMissing) return 'restored order';
            select.multiple = true;
            select.removeAttribute('size');
            if (!select.checkValidity()) return 'multiple';
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn datalist_options_first_access_from_another_realm_retains_the_owner_collection() {
    let mut vm = new_parsed_test_vm(
        "https://datalist-options-creation-realm.test/",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r##"
(() => {
  const w = document.body.appendChild(document.createElement('iframe')).contentWindow;
  for (const [owner, other] of [[w, window], [window, w]]) {
    const data = owner.document.createElement('datalist');
    const get = Object.getOwnPropertyDescriptor(other.HTMLDataListElement.prototype, 'options').get;
    const list = get.call(data);
    if (Object.getPrototypeOf(list) !== owner.HTMLCollection.prototype || list !== data.options) return 'realm';
    const option = owner.document.createElement('option');
    data.appendChild(option);
    if (list[0] !== option || list.length !== 1) return 'insert';
    option.remove();
    if (get.call(data) !== list || list.length) return 'remove';
  }
  return 'ok';
})()
"##,
        )
        .expect("create datalist options in the receiver realm");
    assert_eq!(result, "ok");
}

#[test]
fn select_value_chooses_the_first_duplicate_and_clears_unmatched_options() {
    let mut vm = new_parsed_test_vm(
        "https://select-value-chooses-the-first.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const doc = document.implementation.createHTMLDocument('');
  const select = doc.createElement('select');
  select.multiple = true;
  for (const value of ['e\u0301', 'é', 'é']) {
    const option = doc.createElement('option');
    option.value = value;
    option.selected = true;
    select.append(option);
  }
  const selected = select.selectedOptions;
  let calls = 0;
  const set = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set;
  set.call(select, {toString() { calls++; return 'é'; }});
  const result = [calls, select.selectedIndex, selected.length, selected[0] === select.options[1]];
  set.call(select, 'missing');
  return [...result, select.selectedIndex, selected.length].join('|');
})()
"#,
        )
        .expect("select the first matching duplicate after value coercion");
    assert_eq!(result, "1|1|1|true|-1|0");
}

#[test]
fn radio_peer_deselection_preserves_its_own_checked_dirty_flag() {
    let mut vm = new_storage_html_test_vm("https://radio-peer.test/");
    let result = vm
        .eval(
            r###"
    (() => {

        for (const dirty of [false, true]) {
            const form = document.createElement("form");
            form.innerHTML = '<input type=radio name=g checked><input type=radio name=g>';
            document.body.appendChild(form);
            const [first, second] = form.querySelectorAll("input");
            if (dirty) first.checked = true;
            second.checked = true;
            if (first.checked || !first.defaultChecked) return "peer not deselected";
            second.checked = false;
            first.defaultChecked = false;
            first.defaultChecked = true;
            if (first.checked !== !dirty) return dirty ? "dirty peer reset" : "clean peer dirtied";
            form.reset();
            if (!first.checked || second.checked) return "reset";
            form.remove();
        }
        return "ok";
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn checked_radio_reconciles_peers_when_its_form_attribute_changes() {
    let mut vm = new_storage_html_test_vm("https://radio-form-attribute.test/");
    let result = vm
        .eval(
            r#"
(() => {
  function probe(mutation, removal) {
    const host = document.createElement('div');
    host.innerHTML = '<form id="first"></form><form id="second"></form>' +
      '<input type="radio" name="group" form="first"><input type="radio" name="group"' +
      (removal ? '' : ' form="second"') + '>';
    document.body.appendChild(host);
    try {
      const [moved, peer] = host.querySelectorAll('input');
      moved.checked = true;
      peer.checked = true;
      const separate = moved.form !== peer.form && moved.checked && peer.checked;
      mutation(moved);
      return separate && moved.form === peer.form &&
        moved.matches(':checked') && !peer.matches(':checked') && !peer.checked;
    } finally { host.remove(); }
  }
  return JSON.stringify([
    probe(radio => radio.setAttribute('form', 'second'), false),
    probe(radio => radio.setAttributeNS(null, 'form', 'second'), false),
    probe(radio => radio.removeAttribute('form'), true),
    probe(radio => radio.removeAttributeNS(null, 'form'), true),
  ]);
})()
"#,
        )
        .expect("an explicitly reassociated checked radio should uncheck its new peer");
    assert_eq!(result, "[true,true,true,true]");
}

#[test]
fn form_text_setters_convert_once_before_changing_content() {
    let mut vm = new_storage_html_test_vm("https://form-text.test/");
    let result = vm.eval(r###"
    (() => {

        for (const [tag, key] of [["option", "text"], ["output", "value"], ["output", "defaultValue"]]) {
            const element = document.createElement(tag);
            let calls = 0;
            const value = "\ud800x\udfff";
            element[key] = { toString() { calls++; return value; } };
            if (calls !== 1 || element.textContent !== value) return key + " conversion";
            const marker = {};
            try {
                element[key] = { toString() { throw marker; } };
                return key + " swallowed error";
            } catch (error) {
                if (error !== marker || element.textContent !== value) return key + " mutation";
            }
            element[key] = null;
            if (element.textContent !== "null") return key + " null";
        }
        return "ok";
    })()
    "###).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn output_values_and_form_reset_preserve_utf16_and_mutation_records() {
    let mut vm = new_storage_html_test_vm("https://output-dom-string.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
  function check(condition, message) {
    if (!condition) throw new Error(message);
  }
  customElements.define('output-reset-child', class extends HTMLElement {
    disconnectedCallback() { this.onRemoved(); }
  });

  for (const doc of [document, document.implementation.createHTMLDocument('')]) {
    const form = doc.body.appendChild(doc.createElement('form'));
    const output = form.appendChild(doc.createElement('output'));
    const original = 'default-\uD800';
    const shown = '\uDC00-current';
    const override = '\uD801-override';
    output.appendChild(doc.createElement('span')).textContent = original;
    check(output.value === original && output.defaultValue === original, 'descendant text');

    output.value = shown;
    check(output.value === shown && output.textContent === shown, 'set value');
    check(output.defaultValue === original, 'preserve the original default');
    output.defaultValue = override;
    check(output.value === shown && output.defaultValue === override, 'set the default override');

    const input = form.appendChild(doc.createElement('input'));
    input.defaultValue = 'reset';
    input.value = 'edited';
    let removalObserved = false;
    if (doc === document) {
      const child = output.appendChild(doc.createElement('output-reset-child'));
      child.onRemoved = () => {
        removalObserved = output.value === override && input.value === 'reset';
        output.append(doc.createTextNode('!'));
      };
    }
    const oldChildren = [...output.childNodes];
    const observer = new MutationObserver(() => {});
    observer.observe(output, {childList: true});
    form.reset();
    if (doc === document) {
      check(removalObserved, 'disconnect reaction sees both controls reset');
    }
    const restored = doc === document ? override + '!' : override;
    check(output.value === restored && output.defaultValue === restored, 'reset and clear override');
    const records = observer.takeRecords();
    check(records.length === (doc === document ? 2 : 1), 'reset mutation records');
    const replacement = records[0];
    check(replacement.target === output && replacement.addedNodes.length === 1 &&
          replacement.addedNodes[0].data === override &&
          replacement.removedNodes.length === oldChildren.length &&
          oldChildren.every((child, index) => replacement.removedNodes[index] === child),
          'reset replaces all children and reports their identities');

    output.defaultValue = original;
    check(output.value === original && output.textContent === original, 'set default in default mode');
  }
  return true;
})()"#,
        )
        .expect("output DOMString and reset probe should evaluate"),
        "true"
    );
}

#[test]
fn select_option_peer_attribute_preserves_dirty_selectedness_until_reset() {
    let mut vm = new_storage_html_test_vm("https://option-peer-dirtiness.test/");
    let result = vm.eval(r##"
        (() => {
            for (const set of [
                select => select.value = 'two',
                select => select.selectedIndex = 1,
                select => select.options.selectedIndex = 1,
            ]) {
                const form = document.body.appendChild(document.createElement('form'));
                form.innerHTML = '<select><option>one</option><option>two</option><option>three</option></select>';
                const select = form.firstChild;
                const [,two,three] = select.options;
                const selected = select.selectedOptions;
                set(select);
                three.defaultSelected = true;
                if (select.selectedIndex !== 2 || two.selected) return 'peer selection';
                two.defaultSelected = true;
                if (select.value !== 'three' || selected.length !== 1 || selected[0] !== three) return 'lost dirtiness';
                three.defaultSelected = false;
                if (select.selectedIndex !== 0 || two.selected) return 'fallback';
                form.reset();
                if (select.value !== 'two' || selected[0] !== two) return 'reset';
                form.remove();
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[tokio::test]
async fn empty_submitter_overrides_do_not_fall_through_to_the_form() {
    for (attributes, method, content_type) in [
        ("", "POST", Some("text/plain")),
        (
            "formenctype=''",
            "POST",
            Some("application/x-www-form-urlencoded"),
        ),
        ("formmethod=''", "GET", None),
    ] {
        let loader = static_http_loader([]);
        let mut vm = new_parsed_page_task_executor_test_vm(
            "https://form-override.test/",
            "<!doctype html><body>",
            &loader,
        );
        vm.eval(&format!(r#"
            document.body.innerHTML = "<form method=post enctype=text/plain action=/send><input name=q value=yes><button {attributes}>go</button></form>";
            document.querySelector("form").requestSubmit(document.querySelector("button"));
        "#)).unwrap();
        assert!(
            vm.run_one_dom_manipulation_body_for_test(
                crate::runtime::PageDomManipulationTestFamily::FormNavigation,
            )
            .await
            .unwrap()
        );
        let pending = vm.take_pending_location_navigation_with_seed().unwrap();
        assert_eq!(pending.request_method, method);
        if let Some(content_type) = content_type {
            assert!(
                pending
                    .request_headers
                    .iter()
                    .any(|(name, value)| name.eq_ignore_ascii_case("Content-Type")
                        && value.starts_with(content_type))
            );
        } else {
            assert_eq!(pending.url.query(), Some("q=yes"));
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn listbox_mouse_click_replaces_the_selection_before_notifying_listeners() {
    use crate::native_bridge::element::{ClickEventSource, activate_handle_after_pointer_release};

    let mut vm = new_parsed_test_vm("https://listbox-selection.test/", "<!doctype html>");
    vm.eval(
        r#"
        const list = document.createElement('select');
        list.innerHTML = '<option id=one selected>One</option><option id=two>Two</option>' +
            '<optgroup><legend><selectedcontent></selectedcontent></legend></optgroup>';
        document.body.append(list);
        list.multiple = true;
        const content = list.querySelector('selectedcontent');
        const values = nodes => Array.from(nodes, option => option.text).join(',');
        const log = [];
        for (const type of ['input', 'change']) {
            list.addEventListener(type, () => {
                const selected = Array.from(list.options).filter(option => option.selected);
                log.push([type, values(list.selectedOptions), values(selected),
                          values(content.querySelectorAll(':checked'))]);
            });
        }
        "#,
    )
    .unwrap();
    let click = |vm: &mut ScriptVm, id: &str, modifiers| {
        let option = vm
            ._context_host
            .borrow()
            .dom_host()
            .element_handle_by_id(id)
            .unwrap();
        vm.with_default_context_scope_and_checkpoint_for_test(|scope, host| {
            Ok(activate_handle_after_pointer_release(
                scope,
                host,
                option,
                Default::default(),
                0,
                0,
                1,
                modifiers,
                ClickEventSource::Pointer {
                    pointer_id: 1,
                    pointer_type: "mouse",
                },
            ))
        })
        .unwrap();
    };

    click(&mut vm, "two", 0);
    click(&mut vm, "two", 0);
    assert_eq!(
        vm.eval("JSON.stringify(log)").unwrap(),
        r#"[["input","Two","Two","Two"],["change","Two","Two","Two"]]"#
    );

    vm.eval("list.size = 4; log.length = 0").unwrap();
    const CTRL: u8 = 2;
    click(&mut vm, "one", CTRL);
    click(&mut vm, "two", 0);
    assert_eq!(
        vm.eval("JSON.stringify(log)").unwrap(),
        r#"[["input","One,Two","One,Two","One,Two"],["change","One,Two","One,Two","One,Two"],["input","Two","Two","Two"],["change","Two","Two","Two"]]"#
    );

    vm.eval("list.size = 1; log.length = 0").unwrap();
    click(&mut vm, "two", 0);
    assert_eq!(
        vm.eval("JSON.stringify(log)").unwrap(),
        r#"[["input","","",""],["change","","",""]]"#
    );
}

#[test]
fn borrowed_submit_events_retain_the_button_after_it_leaves_the_form() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const form = document.createElement('form'), button = document.createElement('button');
        form.append(button);
        document.body.append(form);
        const submitted = new SubmitEvent('submit',{submitter:button});
        const implicit = new SubmitEvent('submit');
        const submittedProto = Object.getPrototypeOf(submitted);
        const implicitProto = Object.getPrototypeOf(implicit);
        if (Reflect.get(submittedProto, 'submitter', submitted) !== button || Reflect.get(implicitProto, 'submitter', implicit) !== null) return 'initial';
        button.remove();
        if (Reflect.get(submittedProto, 'submitter', submitted) !== button || Reflect.get(submittedProto, 'submitter', submitted) !== submitted.submitter) return 'removed';
        const getter = Object.getOwnPropertyDescriptor(SubmitEvent.prototype,'submitter').get;
        try { getter.call(new Event('submit')); return 'brand'; } catch (e) { if (!(e instanceof TypeError)) throw e; }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn picking_an_option_dirties_only_the_pick_even_on_reselection() {
    let mut vm = new_parsed_test_vm(
        "https://option-pick.test/",
        "<!doctype html><form><select size=3><option>one</option><option selected>two</option><option>three</option></select></form>",
    );
    let result = vm
        .eval(
            r#"
        const select = document.querySelector('select');
        const [first, second, third] = select.options;
        const events = [];
        select.oninput = select.onchange = e => events.push(e.type);
        second.click();
        second.defaultSelected = false;
        const picked = select.value;
        select.form.reset();
        const reset = select.selectedIndex;
        first.defaultSelected = true;
        second.click();
        third.defaultSelected = true;
        const untouched = select.value;
        first.defaultSelected = false;
        first.defaultSelected = true;
        JSON.stringify([picked, reset, untouched, select.value, events])
        "#,
        )
        .unwrap();
    assert_eq!(result, r#"["two",-1,"three","one",["input","change"]]"#);
}

#[cfg(feature = "devtools")]
#[test]
fn arrow_down_dirties_only_the_newly_selected_option() {
    let mut vm = new_parsed_test_vm(
        "https://option-keyboard.test/",
        "<!doctype html><select size=3><option selected>one</option><option>two</option><option>three</option></select>",
    );
    vm.eval(
        r#"
        const select = document.querySelector('select');
        const [first, second, third] = select.options;
        select.focus();
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "ArrowDown", "ArrowDown", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("select.value").unwrap(), "two");
    assert_eq!(
        vm.eval("second.defaultSelected = true; second.defaultSelected = false; select.value")
            .unwrap(),
        "two"
    );
    assert_eq!(
        vm.eval("first.defaultSelected = false; first.defaultSelected = true; select.value")
            .unwrap(),
        "one"
    );
    assert_eq!(
        vm.eval("third.defaultSelected = true; select.value")
            .unwrap(),
        "three"
    );
}
