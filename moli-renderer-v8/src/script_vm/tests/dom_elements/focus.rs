use super::*;

#[tokio::test(flavor = "current_thread")]
async fn fieldset_disabled_setter_preserves_focus_for_foreign_attribute() {
    let loader = crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
        .expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://fieldset-disabled-blur.test/");
    vm.eval(
        r#"
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        const fieldset = body.appendChild(document.createElement('fieldset'));
        const input = fieldset.appendChild(document.createElement('input'));
        fieldset.setAttributeNS('urn:other', 'disabled', '');
        input.focus();
        fieldset.disabled = false;
        "#,
    )
    .unwrap();
    let focused = "document.activeElement === input";
    assert_eq!(vm.eval(focused).unwrap(), "true");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval(focused).unwrap(), "true");

    // The control becomes disabled immediately. Focus is rechecked at the
    // next rendering opportunity, just as for setAttribute("disabled", "").
    vm.eval("fieldset.disabled = true").unwrap();
    assert_eq!(vm.eval("input.matches(':disabled')").unwrap(), "true");
    assert_eq!(vm.eval(focused).unwrap(), "true");
    vm.advance_timers_until_deadline_for_test(&loader)
        .await
        .unwrap();
    assert_eq!(vm.eval("document.activeElement === body").unwrap(), "true");
}

#[tokio::test(flavor = "current_thread")]
async fn fieldset_disabling_blurs_only_effectively_disabled_descendants() {
    let loader = crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
        .expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://fieldset.test/");
    vm.eval(
        r###"
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        const group = body.appendChild(document.createElement('fieldset'));
        group.innerHTML = '<legend><input id=first></legend><legend><input id=later></legend>' +
                          '<a href="#target" id=link>link</a>';
        "###,
    )
    .unwrap();
    for id in ["first", "link", "later"] {
        vm.eval(&format!(
            "group.disabled = false; document.getElementById('{id}').focus()"
        ))
        .unwrap();
        let focused = format!("document.activeElement === document.getElementById('{id}')");
        assert_eq!(vm.eval(&focused).unwrap(), "true", "initial {id}");
        vm.eval("group.disabled = true").unwrap();
        assert_eq!(vm.eval(&focused).unwrap(), "true", "before fixup {id}");
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        let expected = if id == "later" { "false" } else { "true" };
        assert_eq!(vm.eval(&focused).unwrap(), expected, "after fixup {id}");
    }
}

#[cfg(feature = "devtools")]
#[test]
fn editing_host_initial_caret_is_used_by_native_text_input() {
    let mut vm = new_streamed_parser_test_vm(
        "https://editing-focus-input.test/",
        r#"<!doctype html><body><div id="editor" contenteditable><p> abc</p></div>"#,
    );
    vm.eval("document.getElementById('editor').focus()")
        .expect("editor should focus");
    assert!(
        vm.insert_text_into_active_control("X")
            .expect("insert text")
    );
    assert_eq!(
        vm.eval(
            "JSON.stringify([document.getElementById('editor').innerHTML, getSelection().anchorOffset])"
        )
        .expect("text should be inserted at initial caret"),
        r#"["<p> Xabc</p>",2]"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn focus_visible_follows_pointer_and_keyboard_without_moving_focus() {
    let mut vm = new_rendered_test_vm(
        "https://focus-visible-input.test/",
        r#"<!doctype html>
        <style>
          body { margin: 0 }
          div { height: 32px; width: 100px }
          div:focus-visible { color: green }
        </style>
        <div id="target" tabindex="0">Focus</div>
        <div id="other" tabindex="0">Other</div>
        <div id="editor" contenteditable>Text</div>"#,
    );
    vm.eval(
        r#"
        const state = () => {
            const node = document.activeElement;
            return [node.id, node.matches(':focus'), node.matches(':focus-visible'),
                    getComputedStyle(node).color].join('|');
        };
        document.addEventListener('keydown', e => e.preventDefault());
    "#,
    )
    .unwrap();
    let click = |vm: &mut ScriptVm, y| {
        vm.publish_layout_for_test().unwrap();
        for event in ["mousedown", "mouseup"] {
            vm.dispatch_mouse_event_at_point(12., y, event, 0, None, 0., 0.)
                .unwrap();
        }
    };
    click(&mut vm, 12.);
    assert_eq!(
        vm.eval("state()").unwrap(),
        "target|true|false|rgb(0, 0, 0)"
    );
    vm.dispatch_key_event("keydown", "Control", "ControlLeft", "", 2, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("target.matches(':focus-visible')").unwrap(),
        "false"
    );
    vm.dispatch_key_event("keydown", "ArrowRight", "ArrowRight", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("state()").unwrap(),
        "target|true|true|rgb(0, 128, 0)"
    );
    click(&mut vm, 44.);
    assert_eq!(vm.eval("state()").unwrap(), "other|true|false|rgb(0, 0, 0)");
    click(&mut vm, 76.);
    assert_eq!(
        vm.eval("state()").unwrap(),
        "editor|true|true|rgb(0, 128, 0)"
    );
    assert_eq!(
        vm.eval("target.focus(); state()").unwrap(),
        "target|true|false|rgb(0, 0, 0)"
    );
    assert_eq!(
        vm.eval("other.focus({focusVisible: true}); state()")
            .unwrap(),
        "other|true|true|rgb(0, 128, 0)"
    );
    assert_eq!(
        vm.eval("target.focus(); state()").unwrap(),
        "target|true|false|rgb(0, 0, 0)"
    );
    // Typing restores the indicator even on the second keydown, when the
    // input method is already the keyboard.
    for id in ["editor", "target"] {
        vm.eval(&format!("{id}.focus({{focusVisible: false}})"))
            .unwrap();
        assert_eq!(
            vm.eval("state()").unwrap(),
            format!("{id}|true|false|rgb(0, 0, 0)")
        );
        vm.dispatch_key_event("keydown", "ArrowRight", "ArrowRight", "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("state()").unwrap(),
            format!("{id}|true|true|rgb(0, 128, 0)")
        );
    }
}

#[test]
fn focus_options_are_converted_before_moving_focus() {
    let mut vm = new_parsed_test_vm(
        "https://focus-options.test/",
        r#"<input id="field"><button id="other"></button>"#,
    );
    let result = vm
        .eval(
            r#"
        const log = [];
        field.onfocus = () => log.push('focus', field.matches(':focus-visible'));
        field.focus({
            get preventScroll() { log.push('scroll'); return true; },
            get focusVisible() { log.push('visible'); return 0; },
        });
        field.focus({focusVisible: true});
        log.push(field.matches(':focus-visible'));
        const marker = {};
        try {
            other.focus({
                get focusVisible() { throw marker; },
                get preventScroll() { log.push('unexpected'); }
            });
        } catch (e) { log.push(e === marker); }
        try { other.focus(1); } catch (e) { log.push(e instanceof TypeError); }
        log.push(document.activeElement === field);
        field.blur();
        field.focus({focusVisible: undefined});
        log.join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "visible|scroll|focus|false|false|true|true|true|focus|true"
    );
}

#[test]
fn focus_visible_applies_to_the_delegated_target_and_survives_reentrant_focus() {
    let mut vm = new_parsed_test_vm(
        "https://focus-visible-delegate.test/",
        r#"<div id="host"></div><button id="first"></button><button id="last"></button>"#,
    );
    let result = vm
        .eval(
            r#"
        const root = host.attachShadow({mode: 'open', delegatesFocus: true});
        const field = root.appendChild(document.createElement('input'));
        first.focus();
        first.onblur = () => host.focus({focusVisible: false});
        last.focus({focusVisible: true});
        [document.activeElement === host, root.activeElement === field,
         field.matches(':focus'), field.matches(':focus-visible'),
         host.matches(':focus-visible')].join('|')
    "#,
        )
        .unwrap();
    assert_eq!(result, "true|true|true|false|false");
}

#[cfg(feature = "devtools")]
#[test]
fn select_button_subtree_skips_focus_without_reflecting_inert_or_disabled() {
    let mut vm = new_rendered_test_vm(
        "https://select-button.test/",
        r#"<!doctype html>
        <button id="start">Before</button>
        <select id="menu" style="appearance:base-select">
          <button id="display"><span tabindex="0" id="label">Choose</span></button>
          <option>Item</option>
        </select>
        <button id="end">After</button>"#,
    );
    vm.eval("start.focus(); display.focus(); label.focus()")
        .unwrap();
    assert_eq!(vm.eval("document.activeElement.id").unwrap(), "start");
    for target in ["menu", "end"] {
        vm.dispatch_key_event("keydown", "Tab", "Tab", "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), target);
    }
    vm.eval("menu.disabled = true; display.focus(); label.focus()")
        .unwrap();
    assert_eq!(vm.eval("document.activeElement.id").unwrap(), "end");
    assert_eq!(
        vm.eval("display.inert || display.disabled || display.matches(':disabled')")
            .unwrap(),
        "false"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn tab_navigation_uses_one_stop_per_radio_group() {
    let mut vm = new_parsed_test_vm(
        "https://radio-tab.test/",
        r#"<!doctype html>
        <button id="start"></button>
        <form id="f">
          <input type="radio" name="g" id="a">
          <button type="button" id="middle"></button>
          <input type="radio" name="g" id="b">
        </form>
        <input type="radio" name="g" form="f" id="c" checked disabled>
        <button id="end"></button>"#,
    );
    vm.eval("document.getElementById('start').focus()").unwrap();
    let mut step = |setup: &str, key: &str, reverse: bool, expected: &str| {
        if !setup.is_empty() {
            vm.eval(setup).unwrap();
        }
        vm.dispatch_key_event(
            "keydown",
            key,
            key,
            "",
            if reverse { 8 } else { 0 },
            false,
            false,
        )
        .unwrap();
        assert_eq!(
            vm.eval("document.activeElement.id").unwrap(),
            expected,
            "{setup}, {key}, reverse={reverse}"
        );
    };
    // A disabled checked radio does not consume the group's stop.
    step("", "Tab", false, "a");
    step("", "Tab", false, "middle");
    step("", "Tab", false, "end");
    step("", "Tab", true, "middle");
    step("", "Tab", true, "a");
    // A previously focused member still supplies the navigation start.
    step("c.disabled = false", "Tab", false, "middle");
    step("", "Tab", false, "c");
    step("", "Tab", true, "middle");
    step("", "Tab", true, "start");
    step("a.focus(); b.checked = true", "Tab", false, "middle");
    step("", "Tab", false, "b");
    step("", "ArrowDown", false, "c");
    step("", "Tab", false, "end");
    step("", "Tab", true, "c");
    step("c.tabIndex = -1; end.focus()", "Tab", true, "middle");
    step("", "Tab", true, "a");
    step("a.hidden = true; middle.focus()", "Tab", false, "b");
}

#[cfg(feature = "devtools")]
#[test]
fn radio_tab_stops_respect_form_owners_tree_roots_and_names() {
    let mut vm = new_parsed_test_vm(
        "https://radio-scopes.test/",
        r#"<!doctype html>
        <button id="start"></button>
        <input type="radio" name="g" id="first">
        <input type="radio" name="g">
        <form><input type="radio" name="g" id="other" checked></form>
        <input type="radio" name="G" id="capital">
        <input type="radio" id="unnamed">
        <input type="radio" name="" id="empty">
        <div id="host"></div>
        <button id="end"></button>"#,
    );
    vm.eval(r#"
        const root = document.getElementById("host").attachShadow({ mode: "open" });
        root.innerHTML = '<input type="radio" name="g"><input type="radio" name="g" id="inner" checked>';
        document.getElementById("start").focus();
    "#).unwrap();
    for expected in [
        "first", "other", "capital", "unnamed", "empty", "inner", "end",
    ] {
        vm.dispatch_key_event("keydown", "Tab", "Tab", "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("(root.activeElement || document.activeElement).id")
                .unwrap(),
            expected
        );
    }
}

#[test]
fn focus_callbacks_can_redirect_or_cancel_a_transition() {
    for (listener, action, expected) in [
        (
            "a, 'blur'",
            "c.focus()",
            "a:blur:BODY:b,c:focus:c:-,c:focusin:c:-,a:focusout:c:-,active=c",
        ),
        (
            "a, 'focusout'",
            "c.focus()",
            "a:blur:BODY:b,a:focusout:BODY:b,c:focus:c:-,c:focusin:c:-,active=c",
        ),
        (
            "b, 'focus'",
            "c.focus()",
            concat!(
                "a:blur:BODY:b,a:focusout:BODY:b,b:focus:b:a,",
                "b:blur:BODY:c,b:focusout:BODY:c,c:focus:c:b,c:focusin:c:b,active=c",
            ),
        ),
        (
            "a, 'blur'",
            "b.focus()",
            "a:blur:BODY:b,b:focus:b:-,b:focusin:b:-,a:focusout:b:-,active=b",
        ),
        (
            "a, 'blur'",
            "c.focus(); c.blur()",
            concat!(
                "a:blur:BODY:b,c:focus:c:-,c:focusin:c:-,c:blur:BODY:-,c:focusout:BODY:-,",
                "a:focusout:BODY:b,b:focus:b:a,b:focusin:b:a,active=b",
            ),
        ),
        (
            "a, 'blur'",
            "c.focus(); a.addEventListener('focusout', () => c.blur())",
            concat!(
                "a:blur:BODY:b,c:focus:c:-,c:focusin:c:-,",
                "a:focusout:c:-,c:blur:BODY:-,c:focusout:BODY:-,active=BODY",
            ),
        ),
        (
            "a, 'blur'",
            "b.remove()",
            "a:blur:BODY:b,a:focusout:BODY:b,active=BODY",
        ),
        (
            "a, 'blur'",
            "b.disabled = true",
            "a:blur:BODY:b,a:focusout:BODY:b,active=BODY",
        ),
        (
            "a, 'blur'",
            "b.style.display = 'none'",
            "a:blur:BODY:b,a:focusout:BODY:b,active=BODY",
        ),
        (
            "a, 'focusout'",
            "b.style.visibility = 'hidden'",
            "a:blur:BODY:b,a:focusout:BODY:b,active=BODY",
        ),
        (
            "a, 'blur'",
            "b.parentElement.style.visibility = 'hidden'; b.style.visibility = 'visible'",
            "a:blur:BODY:b,a:focusout:BODY:b,b:focus:b:a,b:focusin:b:a,active=b",
        ),
        (
            "a, 'blur'",
            "b.parentElement.inert = true",
            "a:blur:BODY:b,a:focusout:BODY:b,active=BODY",
        ),
    ] {
        let mut vm = new_storage_html_test_vm("https://example.com/");
        let result = vm
            .eval(&format!(
                r#"(() => {{
  document.body.innerHTML = '<input id=a><button id=b>B</button><button id=c>C</button>';
  const [a, b, c] = document.body.children;
  const log = [];
  const active = () => document.activeElement.id || document.activeElement.tagName;
  a.focus();
  for (const element of [a, b, c]) {{
    for (const type of ['blur', 'focusout', 'focus', 'focusin']) {{
      element.addEventListener(type, event => log.push(
        [element.id, type, active(), event.relatedTarget?.id ?? '-'].join(':')
      ));
    }}
  }}
  const listen = (element, type) => element.addEventListener(type, () => {{ {action}; }});
  listen({listener});
  b.focus();
  log.push('active=' + active());
  return log.join(',');
}})()"#,
            ))
            .unwrap();
        assert_eq!(result, expected, "{listener}: {action}");
    }
}

#[test]
fn dialog_autofocus_skips_foreign_attributes() {
    let mut vm = new_parsed_test_vm("https://dialog-autofocus.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
        (() => {
          const dialog = document.createElement('dialog');
          const first = document.createElement('input');
          const second = document.createElement('input');
          first.setAttributeNS('urn:other', 'autofocus', '');
          second.autofocus = true;
          dialog.append(first, second);
          document.body.append(dialog);
          dialog.showModal();
          return document.activeElement === second;
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn change_after_edit_compares_the_final_script_value_on_blur() {
    let mut vm = new_storage_html_test_vm("https://text-change-after-rewrite.test/");
    let result = vm.eval(r##"
        (() => {
            const form = document.body.appendChild(document.createElement('form'));
            for (const tag of ['input','textarea']) {
              const field = form.appendChild(document.createElement(tag));
              field.defaultValue = 'a';
              const seen = [];
              field.onchange = () => seen.push(field.value);
              field.focus();
              field.value = 'b';
              field.blur();
              field.oninput = () => { const raw = field.value; field.value = ''; field.value = raw; };
              function edit(value) {
                field.focus();
                field.select();
                document.execCommand('insertText', false, value);
              }
              edit('c'); edit('b'); field.blur();
              edit('d'); field.blur();
              edit('e'); field.value = 'formatted'; field.blur();
              edit('f'); form.reset(); field.blur();
              edit('g'); form.reset(); field.blur();
              if (seen.join() !== 'd,formatted,a') return tag + ':' + seen;
            }
            return 'ok';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn blur_callbacks_keep_focus_within_on_common_flat_tree_ancestors() {
    let mut vm = new_storage_html_test_vm("https://example.com/");
    let result = vm
        .eval(
            r#"(() => {
  document.body.innerHTML = `<div id=host>
    <button slot=from id=a>A</button><button slot=to id=b>B</button>
  </div>`;
  const host = document.getElementById('host');
  const [a, b] = host.children;
  const shadow = host.attachShadow({mode: 'open'});
  shadow.innerHTML = `
    <style>
      #common:focus-within { background-color: rgb(0, 128, 0) }
      #leaving:focus-within { background-color: rgb(255, 0, 0) }
    </style>
    <div id=common>
      <div id=leaving><slot name=from></slot></div><slot name=to></slot>
    </div>`;
  const common = shadow.getElementById('common');
  const leaving = shadow.getElementById('leaving');
  const log = [];
  const read = stage => log.push([
    stage, a.matches(':focus'), common.matches(':focus-within'),
    leaving.matches(':focus-within'), getComputedStyle(common).backgroundColor,
    getComputedStyle(leaving).backgroundColor,
  ].join(':'));

  a.focus({preventScroll: true});
  read('focused');
  a.addEventListener('blur', () => read('blur'));
  a.addEventListener('focusout', () => read('focusout'));
  b.focus({preventScroll: true});
  read('switched');

  a.focus({preventScroll: true});
  a.addEventListener('blur', () => { b.style.display = 'none'; }, {once: true});
  b.focus({preventScroll: true});
  read('canceled');
  return log.join('|');
})()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "focused:true:true:true:rgb(0, 128, 0):rgb(255, 0, 0)|",
            "blur:false:true:false:rgb(0, 128, 0):rgba(0, 0, 0, 0)|",
            "focusout:false:true:false:rgb(0, 128, 0):rgba(0, 0, 0, 0)|",
            "switched:false:true:false:rgb(0, 128, 0):rgba(0, 0, 0, 0)|",
            "blur:false:true:false:rgb(0, 128, 0):rgba(0, 0, 0, 0)|",
            "focusout:false:true:false:rgb(0, 128, 0):rgba(0, 0, 0, 0)|",
            "canceled:false:false:false:rgba(0, 0, 0, 0):rgba(0, 0, 0, 0)"
        )
    );
}

#[test]
fn slot_reassignment_updates_focus_within_matches_and_computed_style() {
    let probe = r#"((mutation) => {
  const host = document.getElementById('host');
  const input = host.firstElementChild;
  const shadow = host.attachShadow({
    mode: 'open', slotAssignment: mutation === 'assign' ? 'manual' : 'named',
  });
  shadow.innerHTML = `
    <style>
      div { background-color: rgb(0, 0, 0) }
      div:focus-within { background-color: rgb(255, 0, 0) }
    </style>
    <div id="old"><slot name="x"></slot></div>
    <div id="next"><slot name="y"></slot></div>`;
  const old = shadow.getElementById('old');
  const next = shadow.getElementById('next');
  const oldSlot = old.firstElementChild;
  const nextSlot = next.firstElementChild;
  if (mutation === 'assign') oldSlot.assign(input);
  if (mutation === 'name' || mutation === 'remove-name-ns') nextSlot.name = 'x';
  if (mutation === 'remove-slot') nextSlot.removeAttribute('name');

  input.focus({preventScroll: true});
  const read = element => [element.matches(':focus-within'), getComputedStyle(element).backgroundColor];
  const states = [read(old), read(next)];
  if (mutation === 'slot') input.slot = 'y';
  if (mutation === 'slot-ns') input.setAttributeNS(null, 'slot', 'y');
  if (mutation === 'remove-slot') input.removeAttribute('slot');
  if (mutation === 'name') oldSlot.name = 'z';
  if (mutation === 'remove-name-ns') oldSlot.removeAttributeNS(null, 'name');
  if (mutation === 'assign') nextSlot.assign(input);
  return [...states, read(old), read(next), document.activeElement === input].join('|');
})"#;
    let expected = concat!(
        "true,rgb(255, 0, 0)|false,rgb(0, 0, 0)|",
        "false,rgb(0, 0, 0)|true,rgb(255, 0, 0)|true"
    );
    for policy in [
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        for mutation in [
            "slot",
            "slot-ns",
            "remove-slot",
            "name",
            "remove-name-ns",
            "assign",
        ] {
            let mut vm = new_parsed_test_vm(
                "https://slot-focus-within.test/",
                r#"<!doctype html><div id="host"><input slot="x"></div>"#,
            );
            vm.set_layout_policy(policy);
            let result = vm.eval(&format!("{probe}({mutation:?})")).unwrap();
            assert_eq!(result, expected, "{policy:?}, {mutation}");
        }
    }
}

#[test]
fn inserting_an_earlier_slot_updates_focus_within_styles() {
    let probe = r#"((mutation) => {
  const host = document.getElementById('host');
  const input = host.firstElementChild;
  const shadow = host.attachShadow({mode: 'open'});
  shadow.innerHTML = `
    <style>
      div { background-color: rgb(0, 0, 0) }
      div:focus-within { background-color: rgb(255, 0, 0) }
    </style>
    <div id="next"><span></span></div>
    <div id="old"><slot name="x"></slot></div>`;
  const old = shadow.getElementById('old');
  const next = shadow.getElementById('next');
  const oldSlot = old.firstElementChild;
  const slot = document.createElement('slot');
  slot.name = 'x';
  if (mutation === 'move-before') shadow.appendChild(slot);

  input.focus({preventScroll: true});
  const read = element => [element.matches(':focus-within'), getComputedStyle(element).backgroundColor];
  const states = [read(old), read(next), input.assignedSlot === oldSlot];
  if (mutation === 'append-child') next.appendChild(slot);
  if (mutation === 'insert-before') next.insertBefore(slot, next.firstChild);
  if (mutation === 'replace-child') next.replaceChild(slot, next.firstChild);
  if (mutation === 'inner-html') next.innerHTML = '<section><slot name="x"></slot></section>';
  if (mutation === 'move-before') next.moveBefore(slot, null);
  const insertedSlot = next.querySelector('slot');
  states.push(read(old), read(next), input.assignedSlot === insertedSlot);
  next.textContent = '';
  states.push(read(old), read(next), input.assignedSlot === oldSlot, document.activeElement === input);
  return states.join('|');
})"#;
    let expected = concat!(
        "true,rgb(255, 0, 0)|false,rgb(0, 0, 0)|true|",
        "false,rgb(0, 0, 0)|true,rgb(255, 0, 0)|true|",
        "true,rgb(255, 0, 0)|false,rgb(0, 0, 0)|true|true"
    );
    for policy in [
        moli_page_types::LayoutPolicy::Lazy,
        moli_page_types::LayoutPolicy::Realtime,
    ] {
        for mutation in [
            "append-child",
            "insert-before",
            "replace-child",
            "inner-html",
            "move-before",
        ] {
            let mut vm = new_parsed_test_vm(
                "https://inserted-slot-focus-within.test/",
                r#"<!doctype html><div id="host"><input slot="x"></div>"#,
            );
            vm.set_layout_policy(policy);
            let result = vm.eval(&format!("{probe}({mutation:?})")).unwrap();
            assert_eq!(result, expected, "{policy:?}, {mutation}");
        }
    }
}

#[test]
fn focus_converts_the_options_dictionary_before_changing_focus() {
    let mut vm = new_storage_html_test_vm("https://web-api.test/");
    let result = vm.eval(r##"
        (() => {
            const btn = document.body.appendChild(document.createElement('button'));
            for (const el of [btn, document.createElement('button')]) {
              const calls = [];
              const sentinel = {};
              try {
                el.focus({
                  get preventScroll() { calls.push('scroll'); throw sentinel; },
                  get focusVisible() { calls.push('visible'); return true; }
                });
                return false;
              } catch (e) {
                if (e !== sentinel || calls.join() !== 'visible,scroll') return false;
              }
              try { el.focus(5); return false; } catch (e) { if (!(e instanceof TypeError)) return false; }
              if (document.activeElement === el) return false;
            }
            btn.focus(null);
            return document.activeElement === btn;
        })()
    "##).unwrap();
    assert_eq!(result, "true");
}

#[test]
fn foreign_element_focus_methods_validate_native_receivers_before_options() {
    let mut vm = new_storage_test_vm("https://foreign-focus-receivers.test/");
    assert_eq!(
        vm.eval(include_str!(
            "../../../../tests/fixtures/foreign-focus-receivers.js"
        ))
        .expect("foreign focus methods should validate receivers"),
        ""
    );
}

#[test]
fn nested_document_focus_changes_publish_the_viewport_before_element_focus() {
    let mut vm = new_storage_html_test_vm("https://nested-focus-phases.test/");
    let transitions = vm
        .eval(
            r#"
(() => {
  const topInput = document.body.appendChild(document.createElement('input'));
  const outer = document.body.appendChild(document.createElement('iframe'));
  const middle = outer.contentDocument;
  const inner = middle.body.appendChild(middle.createElement('iframe'));
  const child = inner.contentDocument;
  const input = child.body.appendChild(child.createElement('input'));
  topInput.focus();

  const documents = [document, middle, child];
  const events = [];
  const record = name => () => events.push(name + ':' + documents.map(doc =>
    doc.activeElement.tagName + (doc.hasFocus() ? '+' : '-')).join('/'));
  window.addEventListener('blur', record('top-blur'));
  window.addEventListener('focus', record('top-focus'));
  inner.contentWindow.addEventListener('blur', record('child-blur'));
  inner.contentWindow.addEventListener('focus', record('child-focus'));
  topInput.addEventListener('blur', record('top-input-blur'));
  topInput.addEventListener('focus', record('top-input-focus'));
  input.addEventListener('blur', record('child-input-blur'));
  input.addEventListener('focus', record('child-input-focus'));

  input.focus();
  topInput.focus();
  return events.join('|');
})()
"#,
        )
        .unwrap();

    assert_eq!(
        transitions,
        concat!(
            "top-input-blur:BODY+/BODY-/BODY-|",
            "top-blur:IFRAME+/IFRAME+/BODY+|",
            "child-focus:IFRAME+/IFRAME+/BODY+|",
            "child-input-focus:IFRAME+/IFRAME+/INPUT+|",
            "child-input-blur:IFRAME+/IFRAME+/BODY+|",
            "child-blur:BODY+/BODY-/BODY-|",
            "top-focus:BODY+/BODY-/BODY-|",
            "top-input-focus:INPUT+/BODY-/BODY-",
        )
    );
}

#[test]
fn mutating_the_retained_focus_within_subtree_invalidates_its_old_ancestors() {
    let probe = r#"((mutation) => {
  document.body.innerHTML = `
    <style>:focus-within { background-color: rgb(255, 0, 0) }</style>
    <div id=source><div id=common><input id=a><input id=b></div></div>
    <div id=destination></div>`;
  const source = document.getElementById('source');
  const common = document.getElementById('common');
  const destination = document.getElementById('destination');
  const [a, b] = common.children;
  const body = document.body;
  const read = element => [
    element.matches(':focus-within'),
    getComputedStyle(element).backgroundColor === 'rgb(255, 0, 0)',
  ].join(',');

  a.focus({preventScroll: true});
  const states = [read(body), read(source)];
  a.addEventListener('blur', () => {
    states.push(read(body), read(source));
    if (mutation === 'remove') common.remove();
    else if (mutation === 'replace') source.replaceChild(document.createElement('div'), common);
    else if (mutation === 'inner-html') source.innerHTML = '';
    else if (mutation === 'append') destination.appendChild(common);
    else destination.moveBefore(common, null);
    states.push(read(body), read(source), read(destination));
  });
  b.focus({preventScroll: true});
  states.push(read(body), read(source), read(destination), document.activeElement === b);
  return states.join('|');
})"#;
    let removed = concat!(
        "true,true|true,true|true,true|true,true|",
        "false,false|false,false|false,false|false,false|false,false|false,false|false"
    );
    let moved = concat!(
        "true,true|true,true|true,true|true,true|",
        "true,true|false,false|true,true|true,true|false,false|true,true|true"
    );
    for (mutation, expected) in [
        ("remove", removed),
        ("replace", removed),
        ("inner-html", removed),
        ("append", moved),
        ("move-before", moved),
    ] {
        let mut vm = new_storage_html_test_vm("https://example.com/");
        let result = vm.eval(&format!("{probe}({mutation:?})")).unwrap();
        assert_eq!(result, expected, "{mutation}");
    }
}

#[test]
fn focused_subtree_removal_invalidates_shadow_host_dependent_styles() {
    let mut vm = new_storage_test_vm("https://focus-removal-style.test/");
    assert_eq!(
        vm.eval(include_str!(
            "../../../../tests/fixtures/focus-removal-style.js"
        ))
        .expect("focus removal style fixture"),
        ""
    );
}

#[test]
fn removing_an_ancestor_above_a_popover_clears_retained_focus_within() {
    let mut vm = new_rendered_test_vm(
        "https://example.com/",
        r#"<!doctype html>
<style>:focus-within { color: red }</style>
<div id="container"><div id="menu" popover="manual">
  <input id="first"><input id="second">
</div></div>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
  const container = document.getElementById('container');
  const menu = document.getElementById('menu');
  const first = document.getElementById('first');
  const second = document.getElementById('second');
  menu.showPopover();
  first.focus({preventScroll: true});
  const read = element => [
    element.matches(':focus-within'),
    getComputedStyle(element).color === 'rgb(255, 0, 0)',
  ].join(',');
  const states = [];
  first.addEventListener('blur', () => {
    states.push(read(menu), read(container));
    container.remove();
    document.body.appendChild(container);
    states.push(read(menu), read(container));
  });
  second.focus({preventScroll: true});
  return states.join('|');
})()"#,
        )
        .unwrap();
    assert_eq!(result, "true,true|false,false|false,false|false,false");
}

#[test]
fn image_map_area_focus_uses_the_associated_images_rendering() {
    let mut vm = new_rendered_test_vm(
        "https://example.com/",
        r##"<!doctype html>
<img id="image" usemap="#map" width="100" height="100"
     src="data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7">
<map name="map">
  <area id="spot" href="#target" shape="rect" coords="0,0,100,100" style="visibility:hidden">
</map>"##,
    );
    let result = vm
        .eval(
            r#"(() => {
  const image = document.getElementById('image');
  const spot = document.getElementById('spot');
  const tryFocus = () => {
    spot.focus({preventScroll: true});
    const focused = document.activeElement === spot;
    spot.blur();
    return focused;
  };
  const states = [tryFocus()];
  image.style.visibility = 'hidden';
  states.push(tryFocus());
  image.style.visibility = 'visible';
  image.style.display = 'none';
  states.push(tryFocus());
  image.style.display = '';
  image.inert = true;
  states.push(tryFocus());
  image.inert = false;
  image.removeAttribute('usemap');
  states.push(tryFocus());
  image.useMap = '#map';
  states.push(tryFocus());
  return states.join('|');
})()"#,
        )
        .unwrap();
    assert_eq!(result, "true|false|false|false|false|true");
}

#[test]
fn superseded_focus_request_does_not_scroll_the_target() {
    let mut vm = new_rendered_test_vm(
        "https://example.com/",
        r#"<!doctype html>
<button id="first">first</button>
<div id="scroller" style="width:100px;height:100px;overflow:auto">
  <div style="height:400px"></div>
  <button id="target">target</button>
</div>"#,
    );
    vm.eval(
        r#"
first.focus();
first.addEventListener('blur', () => target.focus({preventScroll: true}));
target.focus();
"#,
    )
    .unwrap();
    publish_layout_for_test(&mut vm);
    assert_eq!(
        vm.eval("String(document.activeElement === target && scroller.scrollTop === 0)")
            .unwrap(),
        "true"
    );
}

#[test]
fn removing_an_inactive_child_target_does_not_revive_focus_after_reinsertion() {
    let mut vm = new_storage_page_task_executor_test_vm("https://removing-depart.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const frame = document.createElement('iframe'); body.append(frame);
  const failures = [];
  const check = (value, label) => { if (!value) failures.push(label); };
  // Removing a previously focused element in a departed child leaves the
  // current parent target focused and reinsertion does not revive focus.
  {
    const parentButton = document.createElement('button'); body.append(parentButton);
    const child = frame.contentDocument, input = child.createElement('input'); child.body.append(input);
    input.focus(); parentButton.focus();
    check(child.activeElement === child.body, 'leaving the child selects its viewport');
    const events = []; input.addEventListener('blur', () => events.push('blur'));
    input.remove(); child.body.append(input);
    check(document.activeElement === parentButton && child.activeElement === child.body && !events.length,
      'removing and reinserting the old child target leaves parent focus intact');
    input.remove(); parentButton.remove();
  }
  {
    const parentButton = body.appendChild(document.createElement('button'));
    const child = frame.contentDocument, host = child.createElement('div'); child.body.append(host);
    const shadow = host.attachShadow({mode:'open'}), input = child.createElement('input'); shadow.append(input);
    input.focus();
    check(child.activeElement === host && shadow.activeElement === input,
      'focused child document and shadow root expose the same focused area');
    parentButton.focus();
    check(child.activeElement === child.body && shadow.activeElement === null,
      'leaving the child clears the document and shadow root focused area');
    check(!input.matches(':focus') && !host.matches(':focus') && document.activeElement === parentButton,
      'the parent target owns focus after leaving the child');
    input.remove(); shadow.append(input);
    check(child.activeElement === child.body && shadow.activeElement === null && document.activeElement === parentButton,
      'inactive shadow removal resets local focus without affecting the parent');
    host.remove(); parentButton.remove();
  }
  frame.remove();
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("removing an inactive child target does not revive focus after reinsertion");
    assert_eq!(result, "[]");
}

#[test]
fn window_focus_callback_choosing_the_target_preserves_prevent_scroll() {
    let mut vm = new_rendered_test_vm(
        "https://example.com/",
        r#"<!doctype html>
<button id="outside">outside</button>
<div style="height:250vh"></div>
<iframe id="frame" style="position:absolute;left:250vw"></iframe>"#,
    );
    vm.eval(
        "
const iframe = document.getElementById('frame');
const child = iframe.contentDocument;
child.body.innerHTML = '<input id=target>';
const target = child.getElementById('target');
",
    )
    .unwrap();
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval(
            "
outside.focus({preventScroll: true});
iframe.contentWindow.addEventListener('focus', () => target.focus({preventScroll: true}), {once: true});
target.focus();
const keptScroll = child.activeElement === target && window.scrollX === 0 && window.scrollY === 0;
outside.focus({preventScroll: true});
target.focus();
[keptScroll, window.scrollX > 0 && window.scrollY > 0].join('|');
",
        )
        .unwrap();
    assert_eq!(result, "true|true");
}

#[test]
fn editing_focus_initializes_selection_before_events_and_preserves_existing_ranges() {
    let mut vm = new_storage_html_test_vm("https://example.com/");
    let result = vm.eval(r#"(() => {
        document.body.innerHTML='<div id=a contenteditable><span>abcd</span></div><div id=b contenteditable>wxyz</div>';
        const a=document.getElementById('a'),b=document.getElementById('b'),s=getSelection();
        const log=[];
        for(const node of [a,b])node.addEventListener('focus',()=>{
            log.push([node.id,s.anchorNode===node.querySelector('span')?.firstChild || s.anchorNode===node.firstChild,s.anchorOffset,s.focusOffset,s.toString()]);
        });
        a.focus();s.collapse(a.firstChild.firstChild,2);b.focus();a.focus();
        s.setBaseAndExtent(b.firstChild,1,b.firstChild,3);b.focus();
        a.addEventListener('focus',()=>s.collapse(a.firstChild.firstChild,3),{once:true});
        a.focus();
        const selectedByAuthor=s.anchorNode===a.firstChild.firstChild && s.anchorOffset===3;
        return JSON.stringify({log,selectedByAuthor});
    })()"#).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result).unwrap(),
        serde_json::json!({
            "log":[["a",true,0,0,""],["b",true,0,0,""],["a",true,0,0,""],
                ["b",true,1,3,"xy"],["a",true,0,0,""]],"selectedByAuthor":true,
        })
    );
}

#[test]
fn focus_transitions_publish_state_before_each_event_phase() {
    let mut vm = new_storage_test_vm("https://focus-state.test/");
    let result = vm.eval(r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<style>input { color: red } input:focus { color: blue }</style><input id=a><input id=b>';
  const a = document.getElementById('a'), b = document.getElementById('b');
  a.focus();
  const events = [];
  for (const node of [a, b]) for (const type of ['blur', 'focusout', 'focus', 'focusin']) {
    node.addEventListener(type, e => events.push([
      e.type, e.target.id, document.activeElement.id || 'body',
      e.relatedTarget.id, e.target.matches(':focus'), getComputedStyle(e.target).color
    ].join(':')));
  }
  b.focus();
  return events.join('|');
})()
"#).expect("focus event state fixture");
    assert_eq!(
        result,
        "blur:a:body:b:false:rgb(255, 0, 0)|focusout:a:body:b:false:rgb(255, 0, 0)|focus:b:b:a:true:rgb(0, 0, 255)|focusin:b:b:a:true:rgb(0, 0, 255)"
    );
}

#[test]
fn details_focus_tracks_the_first_summary_after_reordering() {
    let mut vm = new_parsed_test_vm(
        "https://details-focus-tracks-the-first-summary.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const details = document.body.appendChild(document.createElement("details"));
                const first = details.appendChild(document.createElement("summary"));
                const second = details.appendChild(document.createElement("summary"));
                const reset = document.body.appendChild(document.createElement("button"));
                const canFocus = node => {
                    reset.focus();
                    node.focus();
                    return document.activeElement === node;
                };
                check(canFocus(first) && !canFocus(second), "initial summary");
                details.insertBefore(second, first);
                check(!canFocus(first) && canFocus(second), "new first summary");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn focus_moves_between_controls_revealed_by_has_focus() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focus-handoff.test/",
        r#"<!doctype html>
        <style>
          section { display: none }
          main:has(:focus) > section { display: block }
        </style>
        <main><button>Open</button><section><button>Item</button></section></main>"#,
    );
    let result = vm
        .eval(
            r#"
        const [opener, item] = document.querySelectorAll('button');
        const log = [];
        const record = event => log.push(event.type + ':' +
            getComputedStyle(item.parentElement).display);
        opener.addEventListener('blur', record);
        item.addEventListener('focus', record);
        opener.focus();
        __moliDispatchTrustedKey('keydown', 'Tab', 'Tab', false, false, false, false);
        log.push(document.activeElement === item);
        opener.focus();
        item.focus();
        log.push(document.activeElement === item);
        opener.focus();
        opener.addEventListener('blur', () => item.style.display = 'none');
        item.focus();
        log.push(document.activeElement === document.body);
        log.join('|')
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "blur:none|focus:block|true|blur:none|focus:block|true|blur:none|true"
    );
}

#[test]
fn focus_transitions_revalidate_the_target_after_blur_handlers() {
    for mutation in [
        "b.remove()",
        "b.disabled = true",
        "b.hidden = true",
        "b.inert = true",
        "document.implementation.createHTMLDocument().body.append(b)",
    ] {
        let mut vm = new_storage_test_vm("https://focus-target-revalidation.test/");
        let script = r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<input id=a><input id=b>';
  const a = document.getElementById('a'), b = document.getElementById('b');
  a.focus();
  let focused = 0;
  b.addEventListener('focus', () => focused++);
  b.addEventListener('focusin', () => focused++);
  a.addEventListener('blur', () => { /*MUTATION*/ });
  b.focus();
  return [document.activeElement === body, focused].join(':');
})()
"#
        .replace("/*MUTATION*/", mutation);
        assert_eq!(
            vm.eval(&script).expect("target retirement fixture"),
            "true:0",
            "{mutation}"
        );
    }
}

#[test]
fn removing_focused_nodes_resets_state_without_focus_update_events() {
    let mut vm = new_storage_test_vm("https://focus-removal.test/");
    assert_eq!(
        vm.eval(include_str!("../../../../tests/fixtures/focus-removal.js"))
            .expect("focus removal fixture"),
        ""
    );
}

#[test]
fn editing_host_focus_initializes_the_first_visible_dom_caret() {
    let mut vm = new_storage_test_vm("https://editing-focus-selection.test/");
    assert_eq!(
        vm.eval(include_str!(
            "../../../../tests/fixtures/editing-host-focus-selection.js"
        ))
        .expect("editing focus should initialize a native caret"),
        ""
    );
}

#[test]
fn editing_host_focus_preserves_selection_identity_and_native_host_semantics() {
    let mut vm = new_storage_test_vm("https://editing-focus-retention.test/");
    assert_eq!(
        vm.eval(include_str!(
            "../../../../tests/fixtures/editing-host-focus-retention.js"
        ))
        .expect("editing focus should preserve existing host selections"),
        ""
    );
}

#[test]
fn editing_host_focus_selection_uses_owner_realm_and_shadow_boundaries() {
    let mut vm = new_storage_test_vm("https://editing-focus-realms.test/");
    assert_eq!(
        vm.eval(include_str!(
            "../../../../tests/fixtures/editing-host-focus-realms.js"
        ))
        .expect("editing focus should respect realms and shadow trees"),
        ""
    );
}

#[tokio::test]
async fn editing_host_focus_selectionchange_is_queued_and_coalesced() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://editing-focus-events.test/",
        &loader,
    );
    assert_eq!(
        vm.eval(r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<button id="reset"></button><div id="editor" contenteditable>abc</div><div id="other" contenteditable>def</div>';
  globalThis.editingFocusEvents = [];
  document.getElementById('editor').focus();
  document.getElementById('other').focus();
  document.getElementById('reset').focus();
  document.getElementById('other').focus();
  document.addEventListener('selectionchange', event => {
    editingFocusEvents.push([event.target === document, event.bubbles, event.composed].join(':'));
  });
  return editingFocusEvents.length;
})()
"#).expect("selectionchange should not dispatch synchronously"),
        "0"
    );
    for _ in 0..16 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("selection tasks should run")
        {
            break;
        }
    }
    assert_eq!(
        vm.eval("editingFocusEvents.join('|')").expect("event log"),
        "true:false:false"
    );
    vm.eval(
        "editingFocusEvents.length = 0; document.getElementById('reset').focus(); document.getElementById('other').focus();",
    )
    .expect("refocus should retain the range");
    for _ in 0..16 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("refocus tasks should run")
        {
            break;
        }
    }
    assert_eq!(
        vm.eval("editingFocusEvents.length").expect("event log"),
        "0"
    );
}

#[test]
fn text_control_focus_projects_selection_without_replacing_retained_ranges() {
    let mut vm = new_storage_test_vm("https://focus-selection.test/");
    assert_eq!(
        vm.eval(include_str!(
            "../../../../tests/fixtures/text-control-focus-selection.js"
        ))
        .expect("text control focus should update Selection natively"),
        ""
    );
}

#[test]
fn text_control_focus_selection_uses_owner_realm_and_rescopes_shadow_boundaries() {
    let mut vm = new_storage_test_vm("https://focus-selection-realms.test/");
    assert_eq!(
        vm.eval(include_str!(
            "../../../../tests/fixtures/text-control-focus-selection-realms.js"
        ))
        .expect("focus selection should respect owner realms and shadow roots"),
        ""
    );
}

#[tokio::test]
async fn text_control_focus_selectionchange_is_queued_and_coalesced_for_native_targets() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://focus-selection-events.test/",
        &loader,
    );
    assert_eq!(
        vm.eval(r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<input id="a"><input id="b"><button id="reset">reset</button><div id="host"></div>';
  const a = document.getElementById('a');
  const b = document.getElementById('b');
  const shadow = document.getElementById('host').attachShadow({mode: 'closed'});
  const c = shadow.appendChild(document.createElement('input'));
  c.id = 'c';
  globalThis.control = c;
  globalThis.focusSelectionEvents = [];
  a.focus();
  b.focus();
  b.focus();
  c.focus();
  c.blur();
  c.focus();
  // Register after focus to check that event scheduling does not depend on
  // whether a listener existed when the selection changed.
  const recordSelectionChange = event => {
    focusSelectionEvents.push([
      event.target === document ? 'document' : event.target.id,
      event.bubbles, event.composed
    ].join(':'));
  };
  document.addEventListener('selectionchange', recordSelectionChange);
  shadow.addEventListener('selectionchange', recordSelectionChange);
  return focusSelectionEvents.length;
})()
"#).expect("focus should queue selection changes"),
        "0"
    );
    for _ in 0..16 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("focus selection events should dispatch")
        {
            break;
        }
    }
    assert_eq!(
        vm.eval("focusSelectionEvents.join('|')")
            .expect("focus selection event targets should be observable"),
        "a:true:false|b:true:false|document:false:false"
    );
    vm.eval(
        r#"
focusSelectionEvents.length = 0;
document.getElementById('reset').focus();
control.focus();
control.focus();
"#,
    )
    .expect("refocusing should retain selection");
    for _ in 0..16 {
        if !vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("refocus tasks should run")
        {
            break;
        }
    }
    assert_eq!(
        vm.eval("focusSelectionEvents.length")
            .expect("unchanged selection should not dispatch an event"),
        "0"
    );
}

#[test]
fn element_focusability_uses_parsed_tabindex_and_native_defaults() {
    let mut vm = new_storage_test_vm("https://focusability.test/");
    assert_eq!(
        vm.eval(include_str!(
            "../../../../tests/fixtures/element-focusability.js"
        ))
        .expect("element focusability should be observable"),
        ""
    );
}

#[test]
fn dialog_popover_uses_dialog_focus_targets_without_opening_a_modal() {
    let mut vm = new_parsed_test_vm(
        "https://dialog-popover-focus.test/",
        r#"<!doctype html>
        <button id="invoker" popovertarget="panel"></button>
        <dialog id="panel" popover>
          <button disabled></button><button id="first"></button><button id="second"></button>
        </dialog>
        <div id="plain" popover><button></button></div>"#,
    );
    vm.eval(
        r#"
        const invoker = document.getElementById('invoker');
        const panel = document.getElementById('panel');
        const second = document.getElementById('second');
        const check = (show, expected) => {
          invoker.focus();
          show();
          if (!panel.matches(':popover-open') || panel.open || panel.matches(':modal'))
            throw new Error('dialog should be open only as a popover');
          if (document.activeElement.id !== expected)
            throw new Error('expected ' + expected + ', got ' + document.activeElement.id);
          panel.hidePopover();
          if (document.activeElement !== invoker) throw new Error('focus not restored');
        };
        check(() => panel.showPopover(), 'first');
        second.autofocus = true;
        check(() => panel.togglePopover(), 'second');
        panel.autofocus = true;
        check(() => invoker.click(), 'panel');
        panel.autofocus = false;
        panel.replaceChildren();
        check(() => invoker.click(), 'panel');
        document.getElementById('plain').showPopover();
        if (document.activeElement !== invoker) throw new Error('plain popover stole focus');
        "#,
    )
    .expect("dialog popovers should use the dialog focus delegate and restore prior focus");
}

#[test]
fn popover_autofocus_delegates_to_shadow_content_and_finishes_document_autofocus() {
    let mut vm = new_storage_test_vm("https://popover-focus-delegate.test/");
    vm.eval(
        r#"
        const body = document.appendChild(document.createElement('html'))
          .appendChild(document.createElement('body'));
        const panel = body.appendChild(document.createElement('div'));
        panel.popover = 'manual';
        const host = panel.appendChild(document.createElement('div'));
        host.autofocus = true;
        const shadow = host.attachShadow({mode: 'open', delegatesFocus: true});
        const button = shadow.appendChild(document.createElement('button'));
        const other = panel.appendChild(document.createElement('input'));
        other.autofocus = true;
        panel.showPopover();
        if (document.activeElement !== host || shadow.activeElement !== button)
          throw new Error('skipped autofocus delegate');
        "#,
    )
    .expect("an autofocus host can delegate focus before the next candidate");
    vm.with_default_context_scope_and_checkpoint_for_test(|_, runtime_ptr| {
        let runtime = unsafe { &*runtime_ptr };
        assert!(runtime.autofocus_processed(runtime.document_handle()));
        Ok(())
    })
    .unwrap();
}

#[test]
fn popover_tab_order_follows_nested_triggers_in_both_directions() {
    let mut vm = new_streamed_parser_test_vm(
        "https://popover-tab-order.test/",
        r#"<!doctype html>
        <div id="outer" popover>
          <button id="nested" popovertarget="inner"></button>
          <button id="last"></button>
          <button id="first" tabindex="1"></button>
        </div>
        <button id="before"></button>
        <button id="trigger" popovertarget="outer" tabindex="2"></button>
        <button id="after"></button>
        <div id="inner" popover tabindex="0"></div>"#,
    );
    vm.eval(
        r#"
        const trigger = document.getElementById('trigger');
        trigger.click();
        document.getElementById('nested').click();
        const check = (ids, reverse) => {
          document.getElementById(ids[0]).focus();
          for (const id of ids.slice(1)) {
            __moliDispatchTrustedKey('keydown', 'Tab', 'Tab', false, false, false, reverse);
            if (document.activeElement.id !== id)
              throw new Error('expected ' + id + ', got ' + document.activeElement.id);
          }
        };
        const order = ['trigger', 'first', 'nested', 'inner', 'last', 'before', 'after'];
        check(order, false);
        check(order.reverse(), true);
        trigger.disabled = true;
        check(['after', 'first', 'nested', 'inner'], false);
        check(['first', 'after'], true);
        "#,
    )
    .expect("the trigger owns the popover's tabindex order even when disabled");
}

#[test]
fn popover_tab_order_tracks_the_opening_source_until_hide_or_removal() {
    let mut vm = new_streamed_parser_test_vm(
        "https://popover-source-order.test/",
        r#"<!doctype html>
        <div tabindex="0" id="source"><button id="child"></button></div>
        <div tabindex="0" id="host"></div>
        <button id="after"></button>
        <div id="panel" popover="manual"><button id="inside"></button></div>"#,
    );
    vm.eval(
        r#"
        const source = document.getElementById('source');
        const host = document.getElementById('host');
        const panel = document.getElementById('panel');
        const root = host.attachShadow({mode: 'open'});
        root.innerHTML = '<button id="shadow"></button>';
        const step = (id, reverse = false) => {
          __moliDispatchTrustedKey('keydown', 'Tab', 'Tab', false, false, false, reverse);
          const current = root.activeElement || document.activeElement;
          if (current.id !== id) throw new Error('expected ' + id + ', got ' + current.id);
        };
        panel.showPopover({source});
        panel.showPopover({source: host});
        source.focus();
        step('inside');
        step('child');
        step('inside', true);
        panel.hidePopover();
        panel.showPopover({source: host});
        source.focus();
        step('child');
        step('host');
        step('inside');
        step('shadow');
        step('inside', true);
        panel.remove();
        document.body.append(panel);
        panel.showPopover();
        host.focus();
        step('shadow');
        step('after');
        step('inside');
        "#,
    )
    .expect("a new opening replaces the source and an untriggered popover stays in DOM order");
}

#[test]
fn tab_navigation_reaches_the_default_summary_without_focusing_details_itself() {
    let mut vm = new_streamed_parser_test_vm(
        "https://details-tab-order.test/",
        r#"<!doctype html>
        <button id="trigger" popovertarget="panel"></button>
        <button id="after"></button>
        <div id="panel" popover>
          <details hidden></details><details inert></details>
          <details tabindex="-1" open><button></button></details>
          <details><summary hidden></summary></details>
          <details><summary tabindex="-1"></summary></details>
          <details id="item">Text<div><summary>Nested</summary></div><button id="child"></button></details>
          <button id="close"></button>
        </div>"#,
    );
    vm.eval(
        r#"
        const trigger = document.getElementById('trigger');
        const item = document.getElementById('item');
        const check = (id, reverse = false) => {
          __moliDispatchTrustedKey('keydown', 'Tab', 'Tab', false, false, false, reverse);
          if (document.activeElement.id !== id)
            throw new Error('expected ' + id + ', got ' + document.activeElement.id);
        };
        trigger.focus();
        trigger.click();
        item.focus();
        if (item.tabIndex !== -1 || document.activeElement !== trigger)
          throw new Error('the host gained programmatic focus');
        check('item');
        if (item.matches(':focus, :focus-visible') || !item.matches(':focus-within'))
          throw new Error('focus belongs to the default summary');
        check('close');
        check('item', true);
        item.open = true;
        check('child');
        check('item', true);
        check('trigger', true);
        const summary = item.appendChild(document.createElement('summary'));
        summary.id = 'label';
        check('label');
        summary.remove();
        trigger.focus();
        check('item');
        "#,
    )
    .expect("only a direct summary replaces the default keyboard control");
}

#[test]
fn focusable_details_and_its_default_summary_have_separate_tab_stops() {
    let mut vm = new_streamed_parser_test_vm(
        "https://details-host-focus.test/",
        r#"<!doctype html>
        <button id="before"></button>
        <details id="item" tabindex="0">Text</details>
        <button id="after"></button>"#,
    );
    vm.eval(
        r#"
        const item = document.getElementById('item');
        const events = [];
        for (const type of ['focus', 'blur']) item.addEventListener(type, () => events.push(type));
        const tab = (reverse = false) =>
          __moliDispatchTrustedKey('keydown', 'Tab', 'Tab', false, false, false, reverse);
        document.getElementById('before').focus();
        for (const reverse of [false, true]) {
          for (const host of [!reverse, reverse]) {
            tab(reverse);
            if (document.activeElement !== item || item.matches(':focus') !== host ||
                item.matches(':focus-visible') !== host || !item.matches(':focus-within'))
              throw new Error('wrong focus area, expected host=' + host);
          }
          tab(reverse);
          if (document.activeElement.id !== (reverse ? 'before' : 'after'))
            throw new Error('failed to leave details');
        }
        if (events.join() !== 'focus,blur,focus,blur') throw new Error(events.join());
        "#,
    )
    .expect("moving between the host and its summary does not refire host focus events");
}

#[test]
fn blurring_the_default_summary_keeps_its_position_after_the_host() {
    let mut vm = new_streamed_parser_test_vm(
        "https://details-summary-blur.test/",
        r#"<!doctype html>
        <details id="item" tabindex="0">Text</details>
        <button id="after"></button>"#,
    );
    vm.eval(
        r#"
        const item = document.getElementById('item');
        const tab = () => __moliDispatchTrustedKey('keydown', 'Tab', 'Tab', false, false, false, false);
        item.focus();
        tab();
        item.blur();
        if (item.matches(':focus-within')) throw new Error('summary did not blur');
        tab();
        if (document.activeElement.id !== 'after') throw new Error('reentered the summary');
        "#,
    )
    .unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn replacing_a_focused_default_summary_resumes_tab_after_the_summary_slot() {
    let loader = crate::network::ResourceRequestClient::new(&moli_fetch::FetchConfig::default())
        .expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm("https://details-summary-replace.test/");
    vm.eval(
        r#"
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        const tab = reverse =>
          __moliDispatchTrustedKey('keydown', 'Tab', 'Tab', false, false, false, reverse);
        const replace = () => {
          body.innerHTML = '<button id="start"></button><details open id="item"><button id="child"></button></details>';
          document.getElementById('start').focus();
          tab(false);
          const item = document.getElementById('item');
          if (document.activeElement !== item) throw new Error('expected default summary');
          item.appendChild(document.createElement('summary')).id = 'label';
        };
        "#,
    )
    .unwrap();
    for (reverse, expected) in [(false, "child"), (true, "label")] {
        vm.eval("replace()").unwrap();
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        assert_eq!(
            vm.eval("document.activeElement === body && !document.getElementById('item').matches(':focus-within')").unwrap(),
            "true"
        );
        assert_eq!(
            vm.eval(&format!("tab({reverse}); document.activeElement.id"))
                .unwrap(),
            expected
        );
    }
}

#[test]
fn tab_navigation_uses_native_defaults_and_shared_integer_parsing() {
    let mut vm = new_streamed_parser_test_vm(
        "https://focusability-navigation.test/",
        r##"<!doctype html><body>
<input id="start"><a id="nonlink"></a><a id="link" href="#" tabindex="invalid"></a>
<div tabindex="&#xA0;0"></div><div tabindex="&#xB;0"></div><div tabindex="2147483648"></div>
<details open><summary id="summary"></summary><summary></summary></details>
<div id="editing" contenteditable></div>
<svg><a id="svg-link" href="#"></a><defs><rect tabindex="0"></rect></defs><rect id="rect" tabindex="0"></rect></svg>
<math><a id="math-link" href="#"></a><mrow id="row" tabindex="0"></mrow></math>
<button id="end"></button>
</body>"##,
    );
    assert_eq!(
        vm.eval(r#"
(() => {
  const ids = ['start', 'link', 'summary', 'editing', 'svg-link', 'rect', 'math-link', 'row', 'end'];
  const failures = [];
  for (const reverse of [false, true]) {
    const order = reverse ? ids.slice().reverse() : ids;
    document.getElementById(order[0]).focus();
    for (const id of order.slice(1)) {
      __moliDispatchTrustedKey('keydown', 'Tab', 'Tab', false, false, false, reverse);
      if (document.activeElement.id !== id) failures.push(`${reverse}: ${document.activeElement.id} != ${id}`);
    }
  }
  return failures.join(',');
})()
"#).expect("Tab navigation should share programmatic focus eligibility"),
        ""
    );
}

#[test]
fn post_parse_autofocus_uses_connection_order_after_reinsert() {
    let mut vm = new_storage_test_vm("https://autofocus-reinsert.test/");
    vm.eval(
        r#"
(() => {
  const root = document.documentElement ||
    document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<input id="first" autofocus><input id="second" autofocus>';
  const first = document.getElementById('first');
  const second = document.getElementById('second');
  first.remove();
  body.insertBefore(first, second);
})()
"#,
    )
    .expect("autofocus candidates should be reinserted");

    vm.with_default_context_scope_and_checkpoint_for_test(|scope, runtime_ptr| {
        assert!(crate::native_bridge::element::process_post_parse_autofocus(
            scope,
            runtime_ptr,
            unsafe { &*runtime_ptr }.document_handle(),
        ));
        Ok(())
    })
    .expect("autofocus should select a candidate");

    assert_eq!(
        vm.eval("document.activeElement.id")
            .expect("autofocus result should be observable"),
        "second"
    );
}

#[test]
fn image_map_area_focusability_supports_autofocus() {
    let mut vm = new_storage_test_vm("https://area-autofocus.test/");

    let setup = vm
        .eval(
            r##"
(() => {
  const root = document.documentElement ||
    document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = `
    <area id="outside" href="#" autofocus>
    <map name="unused"><area id="unreferenced" href="#" autofocus></map>
    <map name="active">
      <area id="no-href" autofocus>
      <area id="target" href="#" autofocus>
    </map>
    <img usemap="#active">`;

  const rejected = ['outside', 'unreferenced', 'no-href'].map(id => {
    const candidate = document.getElementById(id);
    candidate.focus();
    return document.activeElement !== candidate;
  });
  return rejected.every(Boolean) && document.activeElement === body;
})()
"##,
        )
        .expect("image-map focusability fixture should initialize");
    assert_eq!(setup, "true");

    vm.with_default_context_scope_and_checkpoint_for_test(|scope, runtime_ptr| {
        assert!(
            crate::native_bridge::element::post_parse_autofocus_is_pending(
                unsafe { &*runtime_ptr },
                unsafe { &*runtime_ptr }.document_handle()
            )
        );
        assert!(crate::native_bridge::element::process_post_parse_autofocus(
            scope,
            runtime_ptr,
            unsafe { &*runtime_ptr }.document_handle(),
        ));
        Ok(())
    })
    .expect("image-map area autofocus should run");

    assert_eq!(
        vm.eval("document.activeElement === document.getElementById('target')")
            .expect("image-map autofocus result should remain observable"),
        "true"
    );
}

#[test]
fn editing_focus_uses_native_selection_boundaries_without_author_accessors() {
    let mut vm = new_storage_html_test_vm("https://example.com/");
    assert_eq!(vm.eval(r#"(() => {
        document.body.innerHTML='<div id=editor contenteditable>text</div>';
        const e=document.getElementById('editor'),text=e.firstChild,s=getSelection();
        const anchor=Object.getOwnPropertyDescriptor(Selection.prototype,'anchorNode').get;
        let calls=0;const fail=()=>{calls++;throw new Error('author getter');};
        for(const [node,key] of [[e,'ownerDocument'],[text,'ownerDocument'],[text,'nodeType'],[s,'anchorNode'],[s,'focusNode']])
            Object.defineProperty(node,key,{configurable:true,get:fail});
        window.getSelection=fail;window.Range=fail;s.collapse=fail;e.focus();
        return String(calls===0 && anchor.call(s)===text);
    })()"#).unwrap(),"true");
}

#[test]
fn editing_focus_skips_hidden_text_and_empty_markup_but_stops_before_noneditable_content() {
    for (prefix, at_host) in [
        ("<span style='display:none'>hidden</span>", false),
        ("<span style='visibility:hidden'>hidden</span>", false),
        (
            "<span style='display:block;content-visibility:hidden'>hidden</span>",
            false,
        ),
        ("<span inert>hidden</span>", true),
        ("<span></span>", false),
        ("<!--comment-->", false),
        ("<span contenteditable=false>skip</span>", true),
        ("<br>", true),
    ] {
        let mut vm = new_rendered_test_vm(
            "https://example.com/",
            &format!("<!doctype html><div id=editor contenteditable>{prefix}visible</div>"),
        );
        assert_eq!(vm.eval(&format!(r#"(() => {{
            const e=document.getElementById('editor');e.focus();const s=getSelection();
            return String(s.anchorNode===({at_host}?e:e.lastChild) && s.anchorOffset===0 && s.isCollapsed);
        }})()"#)).unwrap(), "true", "{prefix}");
    }
}

#[test]
fn focus_prevent_scroll_controls_real_nested_scroll_container_reveal() {
    let mut vm = new_storage_test_vm("https://focus-prevent-scroll.test/");

    vm.eval(
        r#"
(() => {
  const root = document.documentElement ||
    document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = `
    <button id="first">first</button>
    <div id="scroller" style="width:100px;height:100px;overflow:auto">
      <div style="width:500px;height:400px"></div>
      <button id="target" style="margin-left:400px">target</button>
    </div>`;
  return 'installed';
})()
"#,
    )
    .expect("focus scroll fixture should initialize");
    refresh_layout_for_test(&mut vm);

    vm.eval(
        r#"
(() => {
  const first = document.getElementById('first');
  const scroller = document.getElementById('scroller');
  const target = document.getElementById('target');

  target.focus({ preventScroll: true });
  const prevented = scroller.scrollLeft === 0 && scroller.scrollTop === 0;
  const focused = document.activeElement === target;
  first.focus();
  target.focus();
  window.beforeReveal = [prevented, focused];
})()
"#,
    )
    .expect("focus preventScroll probe should evaluate");

    publish_layout_for_test(&mut vm);
    let result = vm
        .eval("beforeReveal.concat(scroller.scrollLeft > 0, scroller.scrollTop > 0).join('|')")
        .unwrap();
    assert_eq!(result, "true|true|true|true");
}

#[test]
fn focusing_contenteditable_in_child_frame_reveals_authored_frame_position() {
    let mut vm = new_storage_test_vm("https://focus-scroll.test/");

    vm.eval(
        r#"
  const root = document.documentElement ||
    document.appendChild(document.createElement('html'));
  const head = document.head || root.appendChild(document.createElement('head'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const style = document.createElement('style');
  style.textContent = `
    iframe { position: absolute; left: 250vw; }
    .spacer { width: 100vw; height: 250vh; }
  `;
  head.appendChild(style);

  const first = document.createElement('div');
  first.contentEditable = 'true';
  const spacer = document.createElement('div');
  spacer.className = 'spacer';
  const frame = document.createElement('iframe');
  body.append(first, spacer, frame);

  const childDocument = frame.contentDocument;
  childDocument.open();
  childDocument.write('<div id="target" contenteditable="true">target</div>');
  childDocument.close();
  const target = childDocument.getElementById('target');
"#,
    )
    .expect("prepare child focus fixture");
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval(
            r#"(() => {
  first.focus();
  target.focus();
  const firstX = window.scrollX;
  const firstY = window.scrollY;

  window.scroll(0, 0);
  first.focus();
  target.focus();
  return JSON.stringify({
    beyondViewport: firstX > window.innerWidth && firstY > window.innerHeight,
    repeated: firstX === window.scrollX && firstY === window.scrollY,
    parentRetargeted: document.activeElement === frame,
    childFocused: childDocument.activeElement === target
  });
})()"#,
        )
        .expect("child contenteditable focus scroll probe should evaluate");

    assert_eq!(
        result,
        r#"{"beyondViewport":true,"repeated":true,"parentRetargeted":true,"childFocused":true}"#
    );
}

#[test]
fn focusing_frame_owner_then_input_dispatches_child_window_focus_and_blur() {
    let mut vm = new_storage_test_vm("https://focus-frame-window.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement ||
    document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const input = document.createElement('input');
  const frame = document.createElement('iframe');
  body.append(input, frame);
  const log = [];
  window.onblur = () => log.push('top-window-blur');
  window.onfocus = () => log.push('top-window-focus');
  frame.onfocus = () => log.push('frame-focus');
  frame.onblur = () => log.push('frame-blur');
  frame.contentWindow.onfocus = () => log.push('child-window-focus');
  frame.contentWindow.onblur = () => log.push('child-window-blur');
  input.onfocus = () => log.push('input-focus');

  frame.focus();
  input.focus();
  return `${log.join(',')}|${document.activeElement === input}`;
})()
"#,
        )
        .expect("frame window focus transition probe should evaluate");

    assert_eq!(
        result,
        "top-window-blur,child-window-focus,frame-focus,frame-blur,child-window-blur,top-window-focus,input-focus|true"
    );
}

#[test]
fn blurring_a_focused_frame_returns_focus_to_its_parent_viewport() {
    let mut vm = new_storage_test_vm("https://focus-frame-blur.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement ||
    document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const outer = document.createElement('iframe');
  body.append(outer);
  const parent = outer.contentDocument;
  const frame = parent.createElement('iframe');
  const input = parent.createElement('input');
  parent.body.append(frame, input);
  frame.focus();

  const events = [];
  window.onfocus = () => events.push('top-focus');
  parent.defaultView.onfocus = () => events.push(`parent-focus:${parent.activeElement.tagName}`);
  frame.contentWindow.onblur = () => events.push(`child-blur:${frame.contentDocument.hasFocus()}:${parent.activeElement.tagName}`);

  frame.blur();
  const parentViewportSelected = parent.activeElement === parent.body;
  frame.blur();
  input.focus();
  input.blur();
  return `${events.join(',')}|${parentViewportSelected}|${document.activeElement === outer}|${parent.hasFocus()}`;
})()
"#,
        )
        .expect("nested frame blur should return focus to its owner viewport");

    assert_eq!(
        result,
        "child-blur:false:IFRAME,parent-focus:IFRAME|true|true|true"
    );
}

#[test]
fn focus_within_tracks_popover_top_layer_membership() {
    let mut vm = new_parsed_test_vm(
        "https://focus-within-top-layer.test/",
        r#"<!doctype html>
        <style>
          #menu { display: block }
          #outer { color: black }
          #outer:focus-within { color: red }
        </style>
        <div id="outer"><div id="menu" popover="manual"><input id="input"></div></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const outer = document.getElementById('outer');
  const menu = document.getElementById('menu');
  const input = document.getElementById('input');
  const style = getComputedStyle(outer);
  const sample = () => [
    document.activeElement === input,
    menu.matches(':focus-within'),
    outer.matches(':focus-within'),
    style.color,
  ];
  input.focus();
  const before = sample();
  menu.showPopover();
  const during = sample();
  menu.hidePopover();
  const afterHide = sample();
  menu.showPopover();
  sample();
  menu.removeAttribute('popover');
  return JSON.stringify([before, during, afterHide, sample()]);
})()
"#,
        )
        .expect("focus state should follow popover membership");
    assert_eq!(
        result,
        r#"[[true,true,true,"rgb(255, 0, 0)"],[true,true,false,"rgb(0, 0, 0)"],[true,true,true,"rgb(255, 0, 0)"],[true,true,true,"rgb(255, 0, 0)"]]"#
    );
}

#[test]
fn focus_within_tracks_modal_dialog_top_layer_membership() {
    let mut vm = new_parsed_test_vm(
        "https://focus-within-modal-dialog.test/",
        r#"<!doctype html>
        <style>
          dialog { display: block }
          #outer { color: black }
          #outer:focus-within { color: red }
        </style>
        <div id="outer"><dialog id="dialog"><input id="input"></dialog></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const outer = document.getElementById('outer');
  const dialog = document.getElementById('dialog');
  const input = document.getElementById('input');
  const style = getComputedStyle(outer);
  const sample = () => [document.activeElement === input, dialog.matches(':modal'),
    dialog.matches(':focus-within'), outer.matches(':focus-within'), style.color];
  dialog.show();
  input.focus();
  const states = [sample()];
  dialog.close();
  dialog.showModal();
  states.push(sample());
  dialog.close();
  states.push(sample());
  dialog.showModal();
  dialog.remove();
  outer.append(dialog);
  input.focus();
  states.push(sample());
  return JSON.stringify(states);
})()
"#,
        )
        .expect("focus state should follow modal dialog membership");
    assert_eq!(
        result,
        r#"[[true,false,true,true,"rgb(255, 0, 0)"],[true,true,true,false,"rgb(0, 0, 0)"],[true,false,true,true,"rgb(255, 0, 0)"],[true,false,true,true,"rgb(255, 0, 0)"]]"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn tab_navigation_includes_editable_dialog_hosts() {
    let mut vm = new_parsed_test_vm(
        "https://dialog-tab.test/",
        r#"<!doctype html>
        <button id="start"></button>
        <dialog open><button id="inner"></button></dialog>
        <dialog open contenteditable id="editor"><span contenteditable>text</span><button id="child"></button></dialog>
        <dialog open contenteditable="plaintext-only" id="plain"></dialog>
        <dialog open contenteditable tabindex="-1"></dialog>
        <dialog open tabindex="0" id="explicit"></dialog>
        <button id="end"></button>"#,
    );
    vm.eval("document.getElementById('start').focus()").unwrap();
    let stops = [
        "start", "inner", "editor", "child", "plain", "explicit", "end",
    ];
    for (modifiers, expected) in stops
        .iter()
        .skip(1)
        .map(|id| (0, id))
        .chain(stops.iter().rev().skip(1).map(|id| (8, id)))
    {
        vm.dispatch_key_event("keydown", "Tab", "Tab", "", modifiers, false, false)
            .unwrap();
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), *expected);
    }
}

#[test]
fn focus_on_the_already_focused_element_does_not_scroll_it_back_into_view() {
    let mut vm = new_rendered_test_vm(
        "https://focus-refocus-no-scroll.test/",
        r#"<!doctype html>
<div id="target" tabindex="-1" style="margin-top: 5000px; width: 100px; height: 100px"></div>"#,
    );
    // The first focus() moves focus and reveals the target; without it the
    // re-focus check below would verify nothing.
    vm.eval("target.focus()").unwrap();
    assert_eq!(vm.eval("window.scrollY > 0").unwrap(), "true");
    vm.eval("window.scrollTo(0, 0)").unwrap();
    assert_eq!(vm.eval("String(window.scrollY)").unwrap(), "0");
    // The target already has focus: the focusing steps report that no focus
    // update ran, so focus() must not scroll it back into view.
    vm.eval("target.focus()").unwrap();
    assert_eq!(vm.eval("String(window.scrollY)").unwrap(), "0");
}

#[test]
fn focus_after_preventscroll_focus_on_the_same_element_does_not_scroll() {
    let mut vm = new_rendered_test_vm(
        "https://focus-preventscroll-refocus.test/",
        r#"<!doctype html>
<div id="control" tabindex="-1" style="margin-top: 5000px; width: 100px; height: 100px"></div>
<div id="target" tabindex="-1" style="margin-top: 9000px; width: 100px; height: 100px"></div>"#,
    );
    // Focus moves to the control and scrolls it into view.
    vm.eval("control.focus()").unwrap();
    assert_eq!(vm.eval("window.scrollY > 0").unwrap(), "true");
    vm.eval("window.scrollTo(0, 0)").unwrap();
    // focus({ preventScroll: true }) moves focus without scrolling.
    vm.eval("target.focus({ preventScroll: true })").unwrap();
    assert_eq!(
        vm.eval("String(document.activeElement === target)")
            .unwrap(),
        "true"
    );
    assert_eq!(vm.eval("String(window.scrollY)").unwrap(), "0");
    // The target now has focus without being revealed; a plain focus() on it
    // must not scroll.
    vm.eval("target.focus()").unwrap();
    assert_eq!(vm.eval("String(window.scrollY)").unwrap(), "0");
}

#[test]
fn focus_on_a_delegates_focus_host_with_a_focused_descendant_does_not_move_focus_or_scroll() {
    let mut vm = new_rendered_test_vm(
        "https://focus-delegates-descendant.test/",
        r#"<!doctype html>
<div id="host"></div>"#,
    );
    vm.eval(
        r#"(() => {
  const host = document.getElementById("host");
  const shadowRoot = host.attachShadow({ mode: "open", delegatesFocus: true });
  shadowRoot.innerHTML =
    '<div id="delegate" tabindex="-1" style="width: 100px; height: 100px"></div>' +
    '<div id="focused" tabindex="-1" style="margin-top: 5000px; width: 100px; height: 100px"></div>';
})()"#,
    )
    .unwrap();
    publish_layout_for_test(&mut vm);
    let result = vm
        .eval(
            r#"(() => {
  const host = document.getElementById("host");
  const shadowRoot = host.shadowRoot;
  shadowRoot.getElementById("focused").focus();
  const revealed = window.scrollY > 0;
  window.scrollTo(0, 0);
  host.focus();
  return JSON.stringify({
    revealed,
    active: shadowRoot.activeElement ? shadowRoot.activeElement.id : null,
    scrollY: window.scrollY,
  });
})()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"{"revealed":true,"active":"focused","scrollY":0}"#
    );
}

#[test]
fn focus_skips_controls_inside_svg_definition_trees() {
    let mut vm = new_parsed_test_vm("https://web-api.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r##"
        (() => {
            document.body.innerHTML = '<button id="start"></button><svg>' +
                '<defs><foreignObject><button id="hidden">H</button></foreignObject></defs>' +
                '<symbol><foreignObject><button id="template">T</button></foreignObject></symbol>' +
                '<g><foreignObject><button id="visible">V</button></foreignObject></g></svg>';
            const byId = id => document.getElementById(id);
            byId('start').focus();
            for (const id of ['hidden', 'template']) {
                byId(id).focus();
                if (document.activeElement !== byId('start')) return false;
            }
            byId('visible').focus();
            return document.activeElement === byId('visible');
        })()
    "##,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn tabindex_integer_parsing_controls_focus_across_html_svg_and_mathml() {
    let mut vm = new_storage_page_task_executor_test_vm("https://tabindex-tab.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const reset = body.appendChild(document.createElement('input'));
  const failures = [];
  const svgNS = 'http://www.w3.org/2000/svg';
  const mathNS = 'http://www.w3.org/1998/Math/MathML';
  function check(condition, description) {
    if (!condition) failures.push(description);
  }
  function checkFocus(element, expected, description) {
    reset.focus();
    element.focus({preventScroll: true});
    check((document.activeElement === element) === expected, description);
  }
  const tokens = [
    [null, -1, false], ['', -1, false], ['invalid', -1, false],
    ['\u00a00', -1, false], ['\u000b0', -1, false], ['+ 1', -1, false],
    ['2147483648', -1, false], ['-2147483649', -1, false],
    ['99999999999999999999999', -1, false],
    ['0', 0, true], ['-1', -1, true], ['+1tail', 1, true],
    [' \t\n\r\f0tail', 0, true],
    ['2147483647', 2147483647, true], ['-2147483648', -2147483648, true]
  ];
  for (const [namespace, containerTag, tag] of [
    ['http://www.w3.org/1999/xhtml', 'div', 'div'],
    [svgNS, 'svg', 'rect'], [mathNS, 'math', 'mrow']
  ]) {
    const container = body.appendChild(document.createElementNS(namespace, containerTag));
    const element = container.appendChild(document.createElementNS(namespace, tag));
    for (const [value, tabIndex, focusable] of tokens) {
      if (value === null) element.removeAttribute('tabindex');
      else element.setAttribute('tabindex', value);
      check(element.tabIndex === tabIndex, `${tag} tabIndex ${JSON.stringify(value)}`);
      checkFocus(element, focusable, `${tag} focus ${JSON.stringify(value)}`);
    }
    element.tabIndex = 0;
    const events = [];
    reset.focus();
    for (const type of ['focus', 'focusin', 'blur', 'focusout']) {
      element.addEventListener(type, () => events.push(type));
    }
    element.focus();
    check(element.matches(':focus'), `${tag} :focus after focus`);
    element.blur();
    check(document.activeElement === body && !element.matches(':focus'), `${tag} blur`);
    check(events.join(',') === 'focus,focusin,blur,focusout', `${tag} events: ${events}`);
    container.remove();
  }
  return JSON.stringify(failures);
})()
"#,
        )
        .expect("tabindex integer parsing controls focus across html svg and mathml");
    assert_eq!(result, "[]");
}

#[test]
fn child_focus_transitions_preserve_the_viewport_and_scope_related_targets() {
    // The old element blurs while its Document still has the focused viewport.
    // Moving between Documents does not expose relatedTarget across them.
    for (scenario, expected) in [
        (
            "same-child",
            "blur:a:one:body:body:b|focusout:a:one:body:body:b|focus:b:one:b:body:a|focusin:b:one:b:body:a",
        ),
        (
            "enter-child",
            "blur:main:body:body:body:null|focusout:main:body:body:body:null|focus:b:one:b:body:null|focusin:b:one:b:body:null",
        ),
        (
            "leave-child",
            "blur:a:one:body:body:null|focusout:a:one:body:body:null|focus:main:main:body:body:null|focusin:main:main:body:body:null",
        ),
        (
            "sibling-child",
            "blur:a:one:body:body:null|focusout:a:one:body:body:null|focus:c:two:body:c:null|focusin:c:two:body:c:null",
        ),
    ] {
        let mut vm = new_storage_test_vm("https://child-focus-phases.test/");
        let script = r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<input id=main><iframe id=one></iframe><iframe id=two></iframe>';
  const scenario = /*SCENARIO*/;
  const d1 = document.getElementById('one').contentDocument;
  const d2 = document.getElementById('two').contentDocument;
  d1.body.innerHTML = '<input id=a><input id=b>';
  d2.body.innerHTML = '<input id=c>';
  const a = scenario === 'enter-child' ? document.getElementById('main') : d1.getElementById('a');
  const b = scenario === 'leave-child' ? document.getElementById('main') :
    scenario === 'sibling-child' ? d2.getElementById('c') : d1.getElementById('b');
  const label = node => node?.id || node?.localName || 'null';
  a.focus();
  const events = [];
  for (const node of [a, b]) for (const type of ['blur', 'focusout', 'focus', 'focusin'])
    node.addEventListener(type, e => events.push([
      type, label(e.target), label(document.activeElement), label(d1.activeElement),
      label(d2.activeElement), label(e.relatedTarget)
    ].join(':')));
  b.focus();
  return events.join('|');
})()
"#
        .replace("/*SCENARIO*/", &serde_json::to_string(scenario).unwrap());
        assert_eq!(
            vm.eval(&script).expect("child focus transition fixture"),
            expected,
            "{scenario}"
        );
    }
}

#[test]
fn text_change_commit_can_redirect_a_pending_focus_transition() {
    for (action, expected) in [
        (
            "",
            "change:a:body:null|blur:a:body:b|focusout:a:body:b|focus:b:b:a|focusin:b:b:a;b",
        ),
        (
            "c.focus()",
            "change:a:body:null|focus:c:c:null|focusin:c:c:null|blur:a:c:b|focusout:a:c:null;c",
        ),
    ] {
        let mut vm = new_storage_test_vm("https://focus-change-commit.test/");
        let script = r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<input id=a><input id=b><input id=c>';
  const a = document.getElementById('a'), b = document.getElementById('b'), c = document.getElementById('c');
  a.focus();
  document.execCommand('insertText', false, 'edited');
  const label = node => node?.id || node?.localName || 'null';
  const events = [];
  for (const node of [a, b, c]) for (const type of ['change', 'blur', 'focusout', 'focus', 'focusin'])
    node.addEventListener(type, e => events.push([type, label(e.target), label(document.activeElement), label(e.relatedTarget)].join(':')));
  a.addEventListener('change', () => { /*ACTION*/ }, {once:true});
  b.focus();
  return events.join('|') + ';' + label(document.activeElement);
})()
"#.replace("/*ACTION*/", action);
        assert_eq!(
            vm.eval(&script).expect("text commit focus fixture"),
            expected,
            "{action}"
        );
    }
}

#[test]
fn focusreset_coalesces_removals_after_mutation_observers_and_slotchange() {
    let mut vm = new_parsed_test_vm(
        "https://focusreset-order.test/",
        "<!doctype html><div><button></button><input></div>",
    );
    vm.eval(
        r#"
        const host = document.querySelector('div');
        const slot = host.attachShadow({mode: 'open'}).appendChild(document.createElement('slot'));
        "#,
    )
    .unwrap();
    let sync = vm
        .eval(
            r#"
        const log = [];
        new MutationObserver(() => log.push('observer')).observe(host, {childList: true});
        slot.onslotchange = () => log.push('slot');
        document.onfocusreset = e => {
          log.push(e.type, e.target === document && e.constructor === Event && e.isTrusted &&
                   !e.bubbles && !e.composed && !e.cancelable);
        };
        Promise.resolve().then(() => log.push('before'));
        for (const el of [...host.children]) {
          el.onblur = () => log.push('blur');
          el.focus();
          el.remove();
        }
        Promise.resolve().then(() => log.push('after'));
        document.activeElement === document.body && log.length === 0
        "#,
        )
        .unwrap();
    assert_eq!(sync, "true");
    assert_eq!(
        vm.eval("log.join('|')").unwrap(),
        "before|observer|slot|focusreset|true|after"
    );
}

#[test]
fn focusreset_is_cancelled_by_focus_updates_and_requeued_by_later_removals() {
    let mut vm = new_parsed_test_vm(
        "https://focusreset-cancel.test/",
        "<!doctype html><button></button><button></button><button></button>",
    );
    vm.eval(
        r#"
        const [first, second, third] = document.querySelectorAll('button');
        const log = [];
        document.onfocusreset = () => log.push('reset');
        new MutationObserver((records, observer) => {
          observer.disconnect();
          second.focus();
          second.blur();
          log.push('blurred');
        }).observe(document.body, {childList: true});
        first.focus();
        first.remove();
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("log.join('|')").unwrap(), "blurred");
    vm.eval(
        r#"
        document.addEventListener('focusreset', () => {
          third.focus();
          third.remove();
        }, {once: true});
        second.focus();
        second.remove();
        Promise.resolve().then(() => log.push('between'));
        "#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("log.join('|')").unwrap(),
        "blurred|reset|between|reset"
    );
}

#[test]
fn focusreset_uses_the_document_realm_and_skips_retired_frames() {
    let mut vm = new_parsed_test_vm("https://focusreset-frame.test/", "<!doctype html><body>");
    vm.eval(
        r#"
        const frame = document.body.appendChild(document.createElement('iframe'));
        const child = frame.contentDocument;
        const log = [];
        document.onfocusreset = () => log.push('parent');
        child.onfocusreset = e => log.push('child', e.constructor === frame.contentWindow.Event);
        const removeFocused = () => {
          const input = child.body.appendChild(child.createElement('input'));
          input.focus();
          input.remove();
        };
        removeFocused();
        "#,
    )
    .unwrap();
    assert_eq!(vm.eval("log.join('|')").unwrap(), "child|true");
    vm.eval("removeFocused(); frame.remove()").unwrap();
    assert_eq!(vm.eval("log.join('|')").unwrap(), "child|true|parent");
}

#[test]
fn child_viewport_focus_is_retired_when_its_container_is_removed() {
    let mut vm = new_storage_test_vm("https://focus-viewport-retirement.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<iframe id=frame></iframe>';
  const frame = document.getElementById('frame'), child = frame.contentDocument;
  child.body.innerHTML = '<input id=a>';
  const input = child.getElementById('a');
  input.focus(); input.blur();
  const viewport = document.activeElement === frame && child.activeElement === child.body;
  frame.remove();
  const removed = document.activeElement === body;
  body.append(frame);
  return [viewport, removed, document.activeElement === body].join(':');
})()
"#,
        )
        .expect("child viewport retirement fixture");
    assert_eq!(result, "true:true:true");
}

#[test]
fn focus_options_convert_before_dispatch_and_preserve_focus_on_error() {
    let mut vm = new_parsed_test_vm(
        "https://focus-options.test/",
        r#"<input id="field"><button id="other"></button>"#,
    );
    let result = vm
        .eval(
            r#"
        const log = [];
        field.onfocus = () => log.push('focus');
        field.focus({
            get preventScroll() { log.push('scroll'); return true; },
            get focusVisible() { log.push('visible'); return 0; },
        });
        const marker = {};
        try {
            other.focus({
                get focusVisible() { throw marker; },
                get preventScroll() { log.push('unexpected'); }
            });
        } catch (e) { log.push(e === marker); }
        try { other.focus(1); } catch (e) { log.push(e instanceof TypeError); }
        log.push(document.activeElement === field);
        log.join('|')
    "#,
        )
        .unwrap();
    assert_eq!(result, "visible|scroll|focus|true|true|true");
}

#[test]
fn reentrant_focus_handlers_preserve_the_completed_transition() {
    // A temporary focus that is blurred before the handler returns does not
    // cancel the request. Removal itself does not run focus update steps.
    for (source, event_type, action, expected) in [
        (
            "a",
            "blur",
            "c.focus()",
            "blur:a:body:b|focus:c:c:null|focusin:c:c:null|focusout:a:c:null;c",
        ),
        (
            "a",
            "blur",
            "b.focus()",
            "blur:a:body:b|focus:b:b:null|focusin:b:b:null|focusout:a:b:null;b",
        ),
        (
            "a",
            "blur",
            "a.focus()",
            "blur:a:body:b|focus:a:a:null|focusin:a:a:null|focusout:a:a:null;a",
        ),
        (
            "a",
            "blur",
            "c.focus(); c.blur()",
            "blur:a:body:b|focus:c:c:null|focusin:c:c:null|blur:c:body:null|focusout:c:body:null|focusout:a:body:b|focus:b:b:a|focusin:b:b:a;b",
        ),
        (
            "a",
            "blur",
            "c.focus(); a.addEventListener('focusout', () => c.blur(), {once:true})",
            "blur:a:body:b|focus:c:c:null|focusin:c:c:null|focusout:a:c:null|blur:c:body:null|focusout:c:body:null;body",
        ),
        (
            "a",
            "focusout",
            "c.focus()",
            "blur:a:body:b|focusout:a:body:b|focus:c:c:null|focusin:c:c:null;c",
        ),
        (
            "a",
            "focusout",
            "c.focus(); c.blur()",
            "blur:a:body:b|focusout:a:body:b|focus:c:c:null|focusin:c:c:null|blur:c:body:null|focusout:c:body:null|focus:b:b:a|focusin:b:b:a;b",
        ),
        (
            "b",
            "focus",
            "c.focus()",
            "blur:a:body:b|focusout:a:body:b|focus:b:b:a|blur:b:body:c|focusout:b:body:c|focus:c:c:b|focusin:c:c:b;c",
        ),
        (
            "b",
            "focus",
            "b.blur()",
            "blur:a:body:b|focusout:a:body:b|focus:b:b:a|blur:b:body:null|focusout:b:body:null;body",
        ),
        (
            "b",
            "focus",
            "b.remove()",
            "blur:a:body:b|focusout:a:body:b|focus:b:b:a;body",
        ),
    ] {
        let mut vm = new_storage_test_vm("https://focus-reentry.test/");
        let script = r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<input id=a><input id=b><input id=c>';
  const a = document.getElementById('a'), b = document.getElementById('b'), c = document.getElementById('c');
  a.focus();
  const label = node => node === body ? 'body' : node?.id ?? 'null';
  const events = [];
  for (const node of [a, b, c]) for (const type of ['blur', 'focusout', 'focus', 'focusin'])
    node.addEventListener(type, e => events.push([e.type, e.target.id, label(document.activeElement), label(e.relatedTarget)].join(':')));
  /*SOURCE*/.addEventListener(/*TYPE*/, () => { /*ACTION*/ }, {once:true});
  b.focus();
  return events.join('|') + ';' + label(document.activeElement);
})()
"#
            .replace("/*SOURCE*/", source)
            .replace("/*TYPE*/", &serde_json::to_string(event_type).unwrap())
            .replace("/*ACTION*/", action);
        assert_eq!(
            vm.eval(&script).expect("reentrant focus fixture"),
            expected,
            "{source} {event_type}: {action}"
        );
    }
}

#[test]
fn shadow_root_active_element_tracks_focus_event_phases() {
    let mut vm = new_storage_test_vm("https://shadow-focus-phases.test/");
    let result = vm.eval(r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  body.innerHTML = '<div id=host></div>';
  const host = document.getElementById('host');
  const shadow = host.attachShadow({mode:'closed'});
  shadow.innerHTML = '<input id=a><input id=b>';
  const a = shadow.querySelector('#a'), b = shadow.querySelector('#b');
  a.focus();
  const events = [];
  for (const node of [a, b]) for (const type of ['blur', 'focusout', 'focus', 'focusin'])
    node.addEventListener(type, e => events.push([
      type, document.activeElement === host, shadow.activeElement?.id ?? 'null', host.matches(':focus-within')
    ].join(':')));
  b.focus();
  return events.join('|');
})()
"#).expect("shadow focus state fixture");
    assert_eq!(
        result,
        "blur:false:null:true|focusout:false:null:true|focus:true:b:true|focusin:true:b:true"
    );
}

#[test]
fn focus_events_observe_their_own_target_and_related_target() {
    let mut vm = new_parsed_test_vm(
        "https://focus.test/",
        "<!doctype html><body><input id=a><input id=b>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const [a, b] = document.querySelectorAll('input');
  a.focus();
  const log = [];
  for (const type of ['blur', 'focus']) {
    document.addEventListener(type, e => {
      log.push([e.type, e.target.id, e.relatedTarget.id, document.activeElement.tagName].join(':'));
    }, true);
  }
  b.focus();
  return log.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "blur:a:b:BODY|focus:b:a:INPUT");
}

#[test]
fn svg_inert_attribute_does_not_hide_a_focusable_descendant() {
    let mut vm = new_parsed_test_vm(
        "https://focus.test/",
        r#"<!doctype html><body><section><svg inert><text tabindex="0">label</text></svg></section>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.querySelector('section');
  const text = document.querySelector('text');
  text.focus();
  const log = [document.activeElement === text];
  text.blur();
  host.inert = true;
  text.focus();
  log.push(document.activeElement !== text);
  host.inert = false;
  text.focus();
  return log.concat(document.activeElement === text).join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|true|true");
}

#[test]
fn autofocus_inside_dialog_does_not_steal_focus_before_opening() {
    let mut vm = new_parsed_test_vm(
        "https://focus.test/",
        "<!doctype html><body><button>start</button><dialog><input autofocus></dialog>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const before = document.querySelector('button');
  const dialog = document.querySelector('dialog');
  const input = document.querySelector('input');
  before.focus();
  input.focus();
  const log = [document.activeElement === before];
  dialog.show();
  input.focus();
  log.push(document.activeElement === input);
  dialog.close();
  before.focus();
  input.focus();
  return log.concat(document.activeElement === before).join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|true|true");
}
