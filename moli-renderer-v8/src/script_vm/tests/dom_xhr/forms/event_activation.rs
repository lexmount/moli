use super::*;

#[test]
fn command_interfaces_apply_reflection_and_webidl_conversion() {
    let mut vm = new_storage_test_vm("https://command-interface.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const container = document.createElement('div');
  const button = document.createElement('button');
  const target = document.createElement('div');
  container.append(button, target);
  host.appendChild(container);

  const initial = button.command;
  button.setAttribute('command', 'ToGgLe-PoPoVeR');
  const builtin = button.command;
  button.setAttribute('command', '--Preserve-Me');
  const custom = button.command;
  button.command = [1, 2, 3];
  const invalid = [button.getAttribute('command'), button.command];

  const defaultEvent = new CommandEvent('command');
  const initialized = new CommandEvent('command', {
    command: null,
    source: target,
  });
  const commandDescriptor = Object.getOwnPropertyDescriptor(
    CommandEvent.prototype,
    'command',
  );
  const sourceDescriptor = Object.getOwnPropertyDescriptor(
    CommandEvent.prototype,
    'source',
  );
  const descriptors = [
    typeof commandDescriptor.get === 'function',
    commandDescriptor.set === undefined,
    typeof sourceDescriptor.get === 'function',
    sourceDescriptor.set === undefined,
  ];
  const rejected = [false, true, {}, new XMLHttpRequest()].map(source => {
    try {
      new CommandEvent('command', { source });
      return false;
    } catch (error) {
      return error instanceof TypeError;
    }
  });

  return JSON.stringify({
    initial,
    builtin,
    custom,
    invalid,
    event: [defaultEvent.command, defaultEvent.source, initialized.command,
            initialized.source === target],
    descriptors,
    rejected,
  });
})()
"#,
        )
        .expect("command interface probe should evaluate");

    assert_eq!(
        result,
        r#"{"initial":"","builtin":"toggle-popover","custom":"--Preserve-Me","invalid":["1,2,3",""],"event":["",null,"null",true],"descriptors":[true,true,true,true],"rejected":[true,true,true,true]}"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn space_key_updates_active_style_between_keydown_and_click() {
    let mut vm = new_parsed_test_vm(
        "https://space-activation.test/",
        r#"<!doctype html>
<style>button { --pressed: no } button:active { --pressed: yes }</style>
<button id="control">Go</button>"#,
    );
    vm.eval(
        r#"
        const button = document.querySelector('button');
        const events = [];
        for (const type of ['keydown', 'keypress', 'keyup', 'click']) {
          button.addEventListener(type, event => {
            events.push([type, button.matches(':active'),
              getComputedStyle(button).getPropertyValue('--pressed').trim(), event.isTrusted]);
            if (type === 'keypress') event.preventDefault();
          });
        }
        button.focus();
    "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", " ", "Space", " ", 0, false, true)
        .unwrap();
    vm.dispatch_key_event("keydown", " ", "Space", "", 0, true, false)
        .unwrap();
    vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["keydown",false,"no",true],["keypress",true,"yes",true],["keydown",true,"yes",true],["keyup",true,"yes",true],["click",false,"no",true]]"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_activation_of_the_default_summary_is_cancelable_and_retargets_to_details() {
    let mut vm = new_parsed_test_vm(
        "https://details-keyboard.test/",
        r#"<!doctype html><button id="start"></button><details id="item">Text</details>"#,
    );
    vm.eval(
        r#"
        const item = document.getElementById('item');
        const clicks = [];
        item.addEventListener('click', e => clicks.push([e.target.id, e.isTrusted, item.open]));
        document.getElementById('start').focus();
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", "Tab", "Tab", "", 0, false, false)
        .unwrap();
    vm.eval("item.click()").unwrap();
    assert_eq!(vm.eval("item.open").unwrap(), "false");
    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("item.open").unwrap(), "true");
    vm.eval("item.addEventListener('click', e => e.preventDefault(), { once: true })")
        .unwrap();
    for expected in ["true", "false"] {
        vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("item.open").unwrap(), "true");
        vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("item.open").unwrap(), expected);
    }
    assert_eq!(
        vm.eval("JSON.stringify(clicks)").unwrap(),
        r#"[["item",false,false],["item",true,false],["item",true,true],["item",true,true]]"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_summary_clicks_are_trusted_and_cancelable() {
    let mut vm = new_parsed_test_vm(
        "https://summary-activation.test/",
        r#"<!doctype html>
        <details id="panel">
          <span>Details</span>
          <summary id="primary">First</summary>
          <summary id="other" tabindex="0">Other</summary>
        </details>"#,
    );
    vm.eval(
        r#"
        const panel = document.getElementById('panel');
        const primary = document.getElementById('primary');
        const other = document.getElementById('other');
        const clicks = [];
        panel.onclick = e => clicks.push([e.target.id, e.isTrusted, panel.open]);
        primary.focus();
        "#,
    )
    .unwrap();
    vm.dispatch_key_event("keydown", " ", "Space", " ", 0, false, true)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([primary.matches(':active'), panel.open, clicks])")
            .unwrap(),
        "[true,false,[]]"
    );
    vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([primary.matches(':active'), panel.open, clicks])")
            .unwrap(),
        r#"[false,true,[["primary",true,false]]]"#
    );

    vm.eval("other.focus()").unwrap();
    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .unwrap();
    vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
        .unwrap();
    vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([document.activeElement.id, clicks.length])")
            .unwrap(),
        r#"["other",1]"#
    );

    vm.eval("primary.focus()").unwrap();
    vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
        .unwrap();
    vm.eval("panel.prepend(other)").unwrap();
    vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([panel.open, clicks.length])")
            .unwrap(),
        "[true,1]"
    );

    vm.eval("other.focus(); other.onclick = e => e.preventDefault()")
        .unwrap();
    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([panel.open, clicks.pop()])")
            .unwrap(),
        r#"[true,["other",true,true]]"#
    );
    vm.eval("other.onclick = null").unwrap();
    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([panel.open, clicks.pop()])")
            .unwrap(),
        r#"[false,["other",true,true]]"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn space_key_requires_an_uncanceled_press_on_the_same_control() {
    let mut vm = new_parsed_test_vm(
        "https://space-cancel.test/",
        r#"<!doctype html><input type="checkbox" id="a"><input type="radio" id="b">"#,
    );
    vm.eval(
        r#"
        const first = document.getElementById('a');
        const second = document.getElementById('b');
        const clicks = [];
        document.addEventListener('click', event => clicks.push(event.target.id));
        first.focus();
    "#,
    )
    .unwrap();
    vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
        .unwrap();
    for (setup, between, pressed) in [
        ("first.onkeydown = e => e.preventDefault()", "", false),
        ("first.onkeydown = () => second.focus()", "", false),
        ("first.onkeyup = e => e.preventDefault()", "", true),
        ("", "second.focus()", true),
        ("", "second.focus(); first.focus()", true),
        (
            "",
            "first.remove(); document.body.append(first); first.focus()",
            true,
        ),
    ] {
        vm.eval("first.onkeydown = null; first.onkeyup = null; first.focus()")
            .unwrap();
        vm.eval(setup).unwrap();
        vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("String(document.querySelector(':active') === first)")
                .unwrap(),
            pressed.to_string(),
            "{setup}"
        );
        vm.eval(between).unwrap();
        vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("JSON.stringify([!!document.querySelector(':active'), clicks, first.checked, second.checked])").unwrap(),
            "[false,[],false,false]", "{setup} / {between}"
        );
    }

    vm.eval("second.focus()").unwrap();
    vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
        .unwrap();
    vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("JSON.stringify([clicks, second.checked])").unwrap(),
        r#"[["b"],true]"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn script_control_click_preserves_focus_and_pending_text_commit() {
    for dispatch in [false, true] {
        for target in [
            "button", "submit", "text", "check", "radio", "select", "textarea",
        ] {
            let mut vm = new_parsed_test_vm(
                "https://script-click-focus.test/",
                r#"<html><body><form>
<input id="origin"><button id="button" type="button">Button</button>
<input id="submit" type="submit"><input id="text"><input id="check" type="checkbox">
<input id="radio" type="radio"><select id="select"><option>A</option></select>
<textarea id="textarea"></textarea></form></body></html>"#,
            );
            vm.eval(
                r#"window.events = []; window.submits = []; window.clicks = [];
const origin = document.getElementById('origin');
for (const type of ['change', 'blur']) origin.addEventListener(type, () => events.push(type));
document.addEventListener('click', e => clicks.push([e.target.id, e.isTrusted, e.detail]));
document.querySelector('form').addEventListener('submit', e => {e.preventDefault(); submits.push(e.submitter.id)});
origin.focus();"#,
            )
            .expect("script activation fixture should initialize");
            vm.dispatch_key_event("keydown", "e", "KeyE", "edited", 0, false, true)
                .expect("actual text input should leave a pending change commit");
            let result = vm
                .eval(&format!(
                    r#"(() => {{
const target = document.getElementById('{target}');
if ({dispatch}) target.dispatchEvent(new MouseEvent('click', {{bubbles:true, cancelable:true}}));
else target.click();
return JSON.stringify({{active:document.activeElement.id, events, clicks, submits,
checked:document.getElementById('check').checked, radio:document.getElementById('radio').checked}});
}})()"#
                ))
                .expect("script activation should evaluate");
            let actual: serde_json::Value = serde_json::from_str(&result).unwrap();
            let submits = if target == "submit" {
                vec!["submit"]
            } else {
                vec![]
            };
            assert_eq!(
                actual,
                serde_json::json!({"active":"origin", "events":[],
                    "clicks":[[target,false,0]], "submits":submits,
                    "checked":target == "check", "radio":target == "radio"}),
                "target={target}, dispatch={dispatch}"
            );
            assert_eq!(
                vm.eval("origin.blur(); events.join('|')").unwrap(),
                "change|blur",
                "explicit blur must still commit the edited origin"
            );
        }
    }
}

#[test]
fn canceled_script_click_keeps_focus_and_rolls_back_activation() {
    for dispatch in [false, true] {
        for target in ["check", "radio", "submit"] {
            let mut vm = new_parsed_test_vm(
                "https://script-click-cancel-focus.test/",
                r#"<html><body><form><input id="origin">
<input id="check" type="checkbox"><input id="radio" type="radio">
<input id="submit" type="submit"></form></body></html>"#,
            );
            let result = vm.eval(&format!(r#"(() => {{
const origin = document.getElementById('origin'); const target = document.getElementById('{target}');
const seen = []; const submissions = [];
document.querySelector('form').addEventListener('submit', e => {{e.preventDefault(); submissions.push(e.submitter.id)}});
target.addEventListener('click', e => {{seen.push([target.checked, e.isTrusted]); e.preventDefault()}});
origin.focus();
if ({dispatch}) target.dispatchEvent(new MouseEvent('click', {{bubbles:true,cancelable:true}})); else target.click();
return JSON.stringify({{active:document.activeElement.id, checked:target.checked, seen, submissions}});
}})()"#)).unwrap();
            let actual: serde_json::Value = serde_json::from_str(&result).unwrap();
            assert_eq!(
                actual,
                serde_json::json!({"active":"origin", "checked":false,
                "seen":[[target != "submit",false]], "submissions":[]}),
                "target={target}, dispatch={dispatch}"
            );
        }
    }
}

#[test]
fn script_label_activation_keeps_its_independent_control_focus_rule() {
    for dispatch in [false, true] {
        for target in ["label", "nested"] {
            let mut vm = new_parsed_test_vm(
                "https://script-label-focus.test/",
                r#"<html><body><input id="origin"><label id="label" for="check">
Label <span id="nested">Nested</span></label><input id="check" type="checkbox"></body></html>"#,
            );
            let result = vm.eval(&format!(r#"(() => {{
const origin = document.getElementById('origin'); const check = document.getElementById('check');
const target = document.getElementById('{target}'); const seen = [];
check.addEventListener('click', () => seen.push(document.activeElement === check));
origin.focus();
if ({dispatch}) target.dispatchEvent(new MouseEvent('click', {{bubbles:true,cancelable:true}})); else target.click();
return JSON.stringify({{active:document.activeElement.id, checked:check.checked, seen}});
}})()"#)).unwrap();
            assert_eq!(
                result, r#"{"active":"check","checked":true,"seen":[true]}"#,
                "target={target}, dispatch={dispatch}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn pointer_release_does_not_reapply_canceled_mouse_focus() {
    for canceled_event in ["none", "mousedown", "pointerdown"] {
        for label in [false, true] {
            let target = if label { "label" } else { "button" };
            let mut vm = new_rendered_test_vm(
                "https://pointer-focus-ownership.test/",
                r#"<html><body><input id="origin" style="position:absolute;left:200px;top:100px">
<button id="button" type="button" style="position:absolute;left:10px;top:10px;width:100px;height:40px">Button</button>
<label id="label" for="check" style="position:absolute;left:10px;top:70px;width:100px;height:40px">Label</label>
<input id="check" type="checkbox" style="position:absolute;left:200px;top:70px"></body></html>"#,
            );
            vm.eval(&format!(
                r#"window.events = []; window.clicks = [];
const origin = document.getElementById('origin');
for (const type of ['change','blur']) origin.addEventListener(type, () => events.push(type));
document.addEventListener('click', e => clicks.push(e.target.id));
document.getElementById('{target}').addEventListener('{canceled_event}', e => e.preventDefault());
origin.focus();"#
            ))
            .unwrap();
            vm.dispatch_key_event("keydown", "e", "KeyE", "edited", 0, false, true)
                .expect("text edit should create a pending commit");
            let y = if label { 85.0 } else { 25.0 };
            vm.dispatch_mouse_event_at_point(25.0, y, "mousedown", 0, None, 0.0, 0.0)
                .expect("pointer down should dispatch");
            vm.dispatch_mouse_event_at_point(25.0, y, "mouseup", 0, None, 0.0, 0.0)
                .expect("pointer up and click should dispatch");
            let result = vm.eval("JSON.stringify({active:document.activeElement.id, events, clicks, checked:document.getElementById('check').checked})").unwrap();
            let actual: serde_json::Value = serde_json::from_str(&result).unwrap();
            let moves_focus = label || canceled_event == "none";
            let events = if moves_focus {
                vec!["change", "blur"]
            } else {
                vec![]
            };
            let clicks = if label {
                vec!["label", "check"]
            } else {
                vec!["button"]
            };
            let active = if label {
                "check"
            } else if moves_focus {
                "button"
            } else {
                "origin"
            };
            assert_eq!(
                actual,
                serde_json::json!({"active":active, "events":events,
                "clicks":clicks, "checked":label}),
                "target={target}, canceled={canceled_event}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[test]
fn keyboard_activation_follows_the_main_summary_on_press_and_release() {
    let mut vm = new_parsed_test_vm(
        "https://summary.test/",
        r#"<!doctype html>
 <details id="panel" open><summary id="one">A</summary><summary id="two" tabindex="0">B</summary></details>"#,
    );
    vm.eval(
        r#"const panel = document.getElementById('panel');
 const one = document.getElementById('one');
 const two = document.getElementById('two');
 const clicks = [];
 panel.onclick = e => clicks.push(e.target.id);
 two.focus();"#,
    )
    .unwrap();
    let send = |vm: &mut ScriptVm, event, key, code| {
        vm.dispatch_key_event(event, key, code, "", 0, false, false)
            .unwrap();
    };
    send(&mut vm, "keydown", "Enter", "Enter");
    assert_eq!(
        vm.eval("clicks.length + ':' + panel.open").unwrap(),
        "0:true"
    );
    vm.eval("one.focus()").unwrap();
    send(&mut vm, "keydown", "Enter", "Enter");
    assert_eq!(vm.eval("clicks + ':' + panel.open").unwrap(), "one:false");
    send(&mut vm, "keydown", " ", "Space");
    assert_eq!(vm.eval("String(panel.open)").unwrap(), "false");
    send(&mut vm, "keyup", " ", "Space");
    assert_eq!(
        vm.eval("clicks + ':' + panel.open").unwrap(),
        "one,one:true"
    );
    vm.eval("panel.prepend(two); two.focus(); two.onkeydown = e => e.preventDefault()")
        .unwrap();
    send(&mut vm, "keydown", "Enter", "Enter");
    assert_eq!(vm.eval("clicks.length").unwrap(), "2");
    vm.eval("two.onkeydown = null").unwrap();
    send(&mut vm, "keydown", "Enter", "Enter");
    assert_eq!(
        vm.eval("clicks + ':' + panel.open").unwrap(),
        "one,one,two:false"
    );
}

#[test]
fn button_command_activation_dispatches_normalized_commands() {
    let mut vm = new_parsed_test_vm("https://command-activation.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
        (() => {
          const button = document.createElement('button');
          const target = document.createElement('dialog');
          const other = document.createElement('div');
          button.type = 'button';
          target.id = 'receiver';
          other.id = 'other';
          button.setAttribute('commandfor', target.id);
          document.body.append(target, other, button);
          const seen = [];
          for (const element of [target, other]) {
            element.addEventListener('command', event => {
              seen.push(element.localName + '/' + event.command);
              event.preventDefault();
            });
          }
          button.setAttributeNS('urn:other', 'command', '--foreign');
          button.click();
          const initial = button.command;
          for (const name of ['bad', '--MiXeD', 'SHOW-MODAL', ' close ']) {
            button.setAttributeNS(null, 'command', name);
            button.click();
          }
          button.setAttribute('commandfor', other.id);
          for (const name of ['SHOW-MODAL', '--MiXeD']) {
            button.setAttributeNS(null, 'command', name);
            button.click();
          }
          return initial === '' && seen.join('|') === 'dialog/--MiXeD|dialog/show-modal|div/--MiXeD';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn popover_command_listeners_can_enable_or_cancel_the_default_action() {
    let mut vm = new_storage_html_test_vm("https://popover-command-dispatch.test/");
    let result = vm.eval(r##"
        (() => {
            const button = document.createElement('button');
            const target = document.createElement('div');
            button.type = 'button';
            target.id = 'receiver';
            button.setAttribute('commandfor', target.id);
            document.body.append(button, target);
            const seen = [];
            target.addEventListener('command', event => {
              if (event.source === button) seen.push(event.command);
              if (seen.length === 2) target.setAttribute('popover','manual');
              if (seen.length === 3) event.preventDefault();
            });
            button.command = 'show-popover';
            button.click();
            if (seen.length !== 1 || target.matches(':popover-open')) return 'dispatch';
            button.click();
            if (!target.matches(':popover-open')) return 'listener';
            button.command = 'hide-popover';
            button.click();
            if (!target.matches(':popover-open')) return 'cancel';
            button.click();
            if (target.matches(':popover-open')) return 'hide';
            return seen.join() === 'show-popover,show-popover,hide-popover,hide-popover' ? 'ok' : 'order';
        })()
    "##).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn dialog_commands_require_a_dialog_before_dispatch() {
    let mut vm = new_parsed_test_vm(
        "https://command-target.test/",
        r#"<!doctype html><button type="button"></button><div id="panel" popover></div><dialog id="dialog"></dialog>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const button = document.querySelector("button");
          const log = [];
          for (const id of ["panel", "dialog"]) {
            const target = document.getElementById(id);
            target.addEventListener("command", event => {
              log.push(id + ":" + event.command);
              event.preventDefault();
            });
            button.setAttribute("commandfor", id);
            for (const command of ["SHOW-MODAL", "close", "request-close", "--Custom"]) {
              button.command = command;
              button.click();
            }
          }
          return log.join(",");
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "panel:--Custom,dialog:show-modal,dialog:close,dialog:request-close,dialog:--Custom"
    );
}

#[test]
fn button_command_reflects_keywords_and_custom_values() {
    let mut vm = new_storage_test_vm("https://button-command.test/");
    let result = vm.eval(r#"
        (() => {
          const button = document.createElement('button');
          const descriptor = Object.getOwnPropertyDescriptor(HTMLButtonElement.prototype, 'command');
          if (!descriptor || !descriptor.enumerable || !descriptor.configurable ||
              descriptor.get.length !== 0 || descriptor.set.length !== 1) return 'descriptor';
          if (button.command !== '') return 'initial';
          for (const keyword of ['toggle-popover', 'show-popover', 'hide-popover',
                                 'toggle-menu', 'show-menu', 'hide-menu',
                                 'show-modal', 'close', 'request-close']) {
            button.setAttribute('command', keyword.toUpperCase());
            if (button.command !== keyword) return keyword;
          }
          button.command = '--Preserve-Me';
          if (button.command !== '--Preserve-Me' ||
              button.getAttribute('command') !== '--Preserve-Me') return 'custom';
          button.command = [1, 2, 3];
          if (button.getAttribute('command') !== '1,2,3' || button.command !== '') return 'invalid';
          button.command = ' close ';
          if (button.command !== '' || button.getAttribute('command') !== ' close ') return 'spaces';
          button.removeAttribute('command');
          return button.command === '' && !Object.hasOwn(button, 'command') ? 'ok' : 'removed';
        })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn button_auto_type_state_tracks_commands_form_owner_and_select_parent() {
    let mut vm = new_parsed_test_vm(
        "https://button-auto-type-state.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const form = document.createElement('form');
  const button = document.createElement('button');
  const target = document.createElement('div');
  target.id = 'target';
  form.append(button, target);
  host.appendChild(form);

  const states = [];
  const events = [];
  const capture = label => states.push(
    `${label}:${button.type}:${button.willValidate}:${button.matches(':valid')}`
  );
  form.addEventListener('submit', event => {
    event.preventDefault();
    events.push('submit');
  });
  target.addEventListener('command', () => events.push('command'));

  capture('initial');
  button.click();

  button.setAttribute('command', '--run');
  button.setAttribute('commandfor', 'target');
  capture('auto-command');
  button.click();
  let requestSubmitError = '';
  try {
    form.requestSubmit(button);
  } catch (error) {
    requestSubmitError = error.name;
  }

  button.type = 'submit';
  capture('explicit-submit');
  button.click();

  button.type = 'button';
  capture('explicit-button');
  button.click();

  button.type = ' submit ';
  capture('invalid-command');
  button.click();

  button.removeAttribute('command');
  button.removeAttribute('commandfor');
  capture('invalid-no-command');
  button.click();

  const select = document.createElement('select');
  const selectButton = document.createElement('button');
  select.appendChild(selectButton);
  host.appendChild(select);

  return JSON.stringify({
    states,
    events,
    requestSubmitError,
    selectButton: `${selectButton.type}:${selectButton.willValidate}:${selectButton.matches(':valid')}`
  });
})()
"#,
        )
        .expect("button Auto type-state probe should evaluate");

    assert_eq!(
        result,
        r#"{"states":["initial:submit:true:true","auto-command:button:false:false","explicit-submit:submit:true:true","explicit-button:button:false:false","invalid-command:button:false:false","invalid-no-command:submit:true:true"],"events":["submit","submit","command","submit"],"requestSubmitError":"TypeError","selectButton":"button:false:false"}"#
    );
}

#[test]
fn dom_activate_dispatches_after_click_with_the_original_shadow_target() {
    let mut vm = new_parsed_test_vm("https://dom-activate.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const seen = [];
  for (const mode of ["open", "closed"]) {
    const host = document.body.appendChild(document.createElement("div"));
    const root = host.attachShadow({ mode });
    const inner = root.appendChild(document.createElement("div"));
    document.addEventListener("click", click => {
      seen.push("click");
      document.addEventListener("DOMActivate", event => {
        if (click.target === host && click.srcElement === host && event.target === host &&
            event.constructor === UIEvent && event.view === window && event.isTrusted &&
            event.bubbles && event.cancelable && event.composed && event.detail === 0)
          seen.push(mode);
      }, { once: true });
    }, { once: true });
    root.addEventListener("DOMActivate", event => {
      if (event.target === inner) seen.push("inner:" + event.detail);
    });
    inner.click();
    const escaped = () => seen.push("escaped");
    document.addEventListener("DOMActivate", escaped);
    inner.dispatchEvent(new MouseEvent("click", { detail: 3 }));
    document.removeEventListener("DOMActivate", escaped);
    host.remove();
  }
  return seen.join(" ");
})()
"#,
        )
        .unwrap();
    assert_eq!(
        result,
        "click inner:0 open inner:3 click inner:0 closed inner:3"
    );
}

#[test]
fn dom_activate_uses_the_clicked_nodes_window_for_listeners_and_event_identity() {
    let mut vm = new_parsed_test_vm(
        "https://dom-activate-window.test/",
        "<!doctype html><iframe></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const child = document.querySelector("iframe").contentWindow;
  const node = child.document.body.appendChild(child.document.createElement("div"));
  const events = [];
  child.addEventListener("DOMActivate", event => {
    events.push(event.constructor === child.UIEvent, event.view === child, event.target === node);
  });
  HTMLElement.prototype.click.call(node);
  return events.join(" ");
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true true true");
}

#[test]
fn dom_activate_cancellation_blocks_form_actions_without_canceling_click() {
    let mut vm = new_parsed_test_vm(
        "https://dom-activate-cancel.test/",
        "<!doctype html><form><button>Go</button><label><input type=checkbox></label></form>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const button = document.querySelector("button");
  const events = [];
  document.addEventListener("DOMActivate", event => {
    events.push(event.target.localName + ":" + event.detail);
    if (event.detail === 4) event.preventDefault();
  });
  document.addEventListener("submit", event => {
    events.push("submit");
    event.preventDefault();
  });
  const click = new MouseEvent("click", { bubbles: true, cancelable: true, detail: 4 });
  Object.defineProperty(click, "detail", { get() { throw Error("author getter"); } });
  events.push(button.dispatchEvent(click), click.defaultPrevented);
  button.click();
  button.addEventListener("click", event => event.preventDefault(), { once: true });
  button.click();
  button.dispatchEvent(new Event("click", { bubbles: true }));
  const box = document.querySelector("input");
  box.onchange = () => events.push("change");
  document.querySelector("label").click();
  return events.join(" ");
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "button:4 true false button:0 submit change label:0");
}

#[test]
fn dispatched_bubbling_child_click_uses_ancestor_button_activation_behavior() {
    let mut vm = new_storage_test_vm("https://button-child-dispatched-click.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const form = document.createElement('form');
  const button = document.createElement('button');
  const child = document.createElement('span');
  button.appendChild(child);
  form.appendChild(button);
  host.appendChild(form);
  const submits = [];
  form.addEventListener('submit', event => {
    event.preventDefault();
    submits.push(event.submitter === button);
  });
  const allowed = child.dispatchEvent(new MouseEvent('click', {
    bubbles: true,
    cancelable: true
  }));
  const nonBubblingAllowed = child.dispatchEvent(new MouseEvent('click', {
    bubbles: false,
    cancelable: true
  }));
  return JSON.stringify({ allowed, nonBubblingAllowed, submits });
})()
"#,
        )
        .expect("bubbling child click activation probe should evaluate");

    assert_eq!(
        result,
        r#"{"allowed":true,"nonBubblingAllowed":true,"submits":[true]}"#
    );
}

#[test]
fn menu_item_commands_respect_disabled_state_and_cancellation() {
    let mut vm = new_parsed_test_vm(
        "https://menu-command.test/",
        r#"<!doctype html><menulist id="list">
          <fieldset id="group" disabled>
            <menuitem id="item" command="SHOW-POPOVER" commandfor="panel">
              <span id="label">Open</span>
            </menuitem>
          </fieldset>
        </menulist><div id="panel" popover></div>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const seen = [];
          panel.addEventListener('command', e => seen.push([e.command, e.source === item]));
          list.showPopover();
          item.click();
          label.click();
          group.disabled = false;
          item.setAttribute('disabled', '');
          item.click();
          item.removeAttribute('disabled');
          item.addEventListener('click', e => e.preventDefault(), {once:true});
          item.click();
          if (seen.length || !list.matches(':popover-open')) return 'blocked';
          panel.addEventListener('command', e => e.preventDefault(), {once:true});
          item.click();
          if (panel.matches(':popover-open') || !list.matches(':popover-open')) return 'canceled';
          label.click();
          if (!panel.matches(':popover-open') || list.matches(':popover-open')) return 'selection';
          return JSON.stringify(seen);
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, r#"[["show-popover",true],["show-popover",true]]"#);
}

#[test]
fn submenu_open_pseudo_tracks_only_the_actual_menu_invoker() {
    let mut vm = new_parsed_test_vm(
        "https://menu-open.test/",
        r#"<!doctype html>
        <style>
          submenu, menuitem { color: black }
          submenu:has(> menuitem:open), menuitem:open { color: green }
        </style>
        <menubar>
          <submenu id="branch"><menuitem id="trigger">File</menuitem>
            <menulist id="list"><menuitem>Close</menuitem></menulist>
          </submenu>
          <menuitem id="other" command="show-popover" commandfor="list">Show</menuitem>
        </menubar>"#,
    );
    let result = vm.eval(r#"
        (() => {
          const list = document.getElementById('list');
          const green = item => getComputedStyle(item).color === 'rgb(0, 128, 0)';
          const check = open => trigger.matches(':open') === open &&
            !other.matches(':open') && !list.matches(':open') &&
            document.querySelector(':open') === (open ? trigger : null) &&
            green(trigger) === open && green(branch) === open;
          if (!check(false)) return 'initial';
          list.addEventListener('beforetoggle', e => e.preventDefault(), {once: true});
          trigger.click();
          if (!check(false)) return 'canceled';
          trigger.click();
          if (!check(true)) return 'shown';
          trigger.setAttribute('command', '--other');
          if (!check(false)) return 'command override';
          trigger.removeAttribute('command');
          if (!check(true)) return 'restored pair';
          let duringHide;
          list.addEventListener('beforetoggle', () => duringHide = trigger.matches(':open'), {once: true});
          list.hidePopover();
          if (!duringHide || !check(false)) return 'hidden';
          other.click();
          if (!list.matches(':popover-open') || !check(false)) return 'unrelated command';
          list.hidePopover();
          list.showPopover({source: trigger});
          if (!check(true)) return 'source';
          list.remove();
          if (!check(false)) return 'removed';
          branch.append(list);
          list.showPopover();
          if (!check(false)) return 'reopened without source';
          return 'ok';
        })()
    "#).expect("the live menu invoker and styles should follow each popover transition");
    assert_eq!(result, "ok");
}

#[test]
fn submenu_activation_preserves_its_menu_and_resolves_the_live_pair() {
    let mut vm = new_parsed_test_vm(
        "https://submenu.test/",
        r#"<!doctype html><menubar>
          <submenu><menuitem id="topItem">Top</menuitem>
            <menulist id="outerList">
              <submenu id="branch"><menuitem id="subItem" disabled>More</menuitem>
                <!-- not part of the pair -->
                <menulist id="childList"></menulist>
              </submenu>
            </menulist>
          </submenu>
        </menubar><menulist id="replacement"></menulist><menu id="legacy"></menu>"#,
    );
    let result = vm
        .eval(
            r#"
      (() => {
        const open = node => node.matches(':popover-open');
        topItem.click();
        if (!open(outerList)) return 'root';
        subItem.click();
        subItem.removeAttribute('disabled');
        subItem.addEventListener('click', e => e.preventDefault(), {once:true});
        subItem.click();
        if (open(childList)) return 'disabled or canceled click';
        childList.addEventListener('beforetoggle', e => e.preventDefault(), {once:true});
        subItem.click();
        if (open(childList) || !open(outerList)) return 'canceled show';
        let sources = [];
        childList.addEventListener('beforetoggle', e => sources.push(e.source));
        subItem.click();
        subItem.click();
        if (!open(childList) || !open(outerList)) return 'repeated activation';
        if (sources.length !== 1 || sources[0] !== subItem) return 'source';
        childList.hidePopover();
        subItem.addEventListener('click', () => childList.replaceWith(replacement), {once:true});
        subItem.click();
        if (!open(replacement) || !open(outerList)) return 'replacement';
        outerList.hidePopover();
        if (open(replacement)) return 'descendant';
        legacy.append(branch);
        subItem.click();
        return open(replacement) ? 'historical menu' : 'ok';
      })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn menu_items_invoke_menulists_through_cancelable_popover_commands() {
    let mut vm = new_parsed_test_vm(
        "https://menulist-command.test/",
        r#"<!doctype html><menubar>
          <menuitem id="trigger" command="toggle-popover" commandfor="targetList">More</menuitem>
        </menubar><menulist id="targetList"></menulist>"#,
    );
    let result = vm
        .eval(
            r#"
      (() => {
        const seen = [];
        const open = () => targetList.matches(':popover-open');
        targetList.addEventListener('command', e => {
          if (e.source === trigger) seen.push(e.command);
        });
        targetList.addEventListener('command', e => e.preventDefault(), {once:true});
        trigger.click();
        if (open()) return 'canceled command';
        trigger.click();
        if (!open()) return 'open';
        trigger.click();
        if (open()) return 'close';
        trigger.setAttribute('command', 'SHOW-POPOVER');
        trigger.click();
        if (!open()) return 'show';
        trigger.setAttribute('command', 'hide-popover');
        trigger.click();
        return open() ? 'hide' : seen.join(',');
      })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "toggle-popover,toggle-popover,toggle-popover,show-popover,hide-popover"
    );
}

#[test]
fn menu_item_commands_use_the_live_target_and_the_original_menu() {
    let mut vm = new_parsed_test_vm(
        "https://menu-command.test/",
        r#"<!doctype html><menulist id="list">
          <menuitem id="item" command="--unused" commandfor="other">Run</menuitem>
        </menulist><menubar id="bar"></menubar><menu id="legacy"></menu>
        <div id="other"></div><div id="receiver"></div>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const seen = [];
          for (const target of [other, receiver]) {
            target.addEventListener('command', e => {
              seen.push(target.id + '/' + e.command);
              bar.append(item);
            });
          }
          list.showPopover();
          item.addEventListener('click', () => {
            item.setAttribute('commandfor', 'receiver');
            item.setAttribute('command', '--KeepCase');
          }, {once:true});
          item.click();
          if (list.matches(':popover-open')) return 'old menu still open';
          item.click();
          legacy.append(item);
          item.click();
          return seen.join('|');
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "receiver/--KeepCase|receiver/--KeepCase");
}

#[test]
fn menu_item_disabled_state_follows_its_owner_and_the_first_legend() {
    let mut vm = new_parsed_test_vm(
        "https://menu.test/",
        r#"<!doctype html><style>
             menuitem:disabled { color: red }
             menuitem:enabled { color: green }
           </style>
           <menubar><fieldset disabled>
             <legend><menuitem id="a">A</menuitem></legend>
             <legend><menuitem id="b">B</menuitem></legend>
             <menuitem id="c">C</menuitem>
           </fieldset></menubar><menu></menu>"#,
    );
    let result = vm
        .eval(
            r#"
    (() => {
      const group = document.querySelector('fieldset');
      const items = [...group.querySelectorAll('menuitem')];
      const [a, b, c] = items;
      const clicks = [];
      group.onclick = e => clicks.push(e.target.id);
      function check(enabled) {
        for (const item of items) {
          const active = enabled.includes(item.id);
          if (item.matches(':enabled') !== active || item.matches(':disabled') === active)
            throw new Error('selector ' + item.id);
          const color = active ? 'rgb(0, 128, 0)' : 'rgb(255, 0, 0)';
          if (getComputedStyle(item).color !== color) throw new Error('style ' + item.id);
          item.click();
        }
        if (clicks.splice(0).join('') !== enabled) throw new Error('clicks ' + enabled);
      }
      check('a');
      a.focus();
      b.focus();
      if (document.activeElement !== a) return 'focus';
      group.prepend(b.parentNode);
      check('b');
      group.disabled = false;
      check('abc');
      c.setAttribute('disabled', '');
      check('ab');
      const legacy = document.querySelector('menu');
      legacy.append(a, c);
      if (legacy.querySelector(':enabled, :disabled')) return 'historical menu';
      group.append(a, c);
      return a.matches(':enabled') && c.matches(':disabled') ? 'ok' : 'reparent';
    })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn checkable_menu_items_track_defaults_and_live_radio_groups() {
    let mut vm = new_parsed_test_vm(
        "https://menu.test/",
        r#"<!doctype html><menulist>
              <menuitemradio defaultchecked></menuitemradio>
              <fieldset><menuitemradio defaultchecked></menuitemradio></fieldset>
              <menuitemcheckbox defaultchecked></menuitemcheckbox>
           </menulist>"#,
    );
    let result = vm.eval(r#"
    (() => {
      const list = document.querySelector('menulist');
      const [one, nested] = document.querySelectorAll('menuitemradio');
      const box = document.querySelector('menuitemcheckbox');
      if (!(one instanceof HTMLMenuItemRadioElement) ||
          !(box instanceof HTMLMenuItemCheckboxElement) ||
          ![one,nested,box].every(x => x.checked && x.matches(':checked:default')))
        return 'initial';
      const two = document.createElement('menuitemradio');
      two.defaultChecked = true;
      list.append(two);
      if (one.checked || !one.defaultChecked || !two.checked || !nested.checked || !box.checked)
        return 'group';
      list.append(one);
      if (one.checked || !two.checked) return 'move';
      one.defaultChecked = false;
      one.defaultChecked = true;
      if (!one.checked || two.checked) return 'clean peer';
      one.checked = true;
      two.checked = true;
      one.defaultChecked = false;
      one.defaultChecked = true;
      if (one.checked || !two.checked || !one.matches(':default:not(:checked)'))
        return 'dirty peer';
      list.remove();
      nested.parentNode.append(two);
      if (!two.checked || nested.checked) return 'detached group';

      box.checked = false;
      box.removeAttribute('defaultchecked');
      box.defaultChecked = true;
      if (box.checked || !box.matches(':default') || 'command' in box) return 'checkbox';
      const getter = Object.getOwnPropertyDescriptor(HTMLMenuItemRadioElement.prototype, 'checked').get;
      try { getter.call(box); return 'receiver'; }
      catch (error) { return error instanceof TypeError ? 'ok' : String(error); }
    })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[tokio::test]
async fn checkable_menu_items_queue_one_checked_event_per_uncanceled_activation() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader("https://menu.test/", &loader);
    let result = vm.eval(r#"
    (() => {
      const menu = document.createElement('menulist');
      menu.innerHTML = '<menuitemradio></menuitemradio><menuitemradio></menuitemradio><menuitemcheckbox></menuitemcheckbox>';
      const root = document.documentElement || document.appendChild(document.createElement('html'));
      const body = document.body || root.appendChild(document.createElement('body'));
      body.append(menu);
      const [a,b,box] = menu.children;
      window.events = [];
      for (const item of [a,b,box]) {
        item.addEventListener('checked', e => events.push([item.localName, e.bubbles, e.cancelable]));
      }
      a.checked = true;
      box.disabled = true;
      box.click();
      box.disabled = false;
      box.addEventListener('click', e => e.preventDefault(), {once:true});
      box.click();
      if (box.checked) return 'disabled or canceled';
      menu.showPopover();
      b.click();
      if (!b.checked || a.checked || menu.matches(':popover-open')) return 'radio';
      box.click();
      box.click();
      if (box.checked) return 'toggle';
      return JSON.stringify(events);
    })()
    "#).unwrap();
    assert_eq!(result, "[]");
    for _ in 0..3 {
        assert!(
            vm.run_one_user_interaction_executor_turn(&loader)
                .await
                .unwrap()
        );
    }
    assert_eq!(
        vm.eval("JSON.stringify(events)").unwrap(),
        r#"[["menuitemradio",false,false],["menuitemcheckbox",false,false],["menuitemcheckbox",false,false]]"#
    );
    assert!(
        !vm.run_one_user_interaction_executor_turn(&loader)
            .await
            .unwrap()
    );
}

#[test]
fn button_menu_commands_preserve_command_events_and_control_the_menulist() {
    let mut vm = new_parsed_test_vm(
        "https://button-menu.test/",
        r#"<!doctype html><button commandfor="actions" command="ToGgLe-MeNu" disabled>Open</button>
           <menulist id="actions"></menulist>"#,
    );
    let result = vm
        .eval(
            r#"
        (() => {
          const button = document.querySelector('button');
          const menu = document.getElementById('actions');
          const open = () => menu.matches(':popover-open');
          const commands = [];
          menu.addEventListener('command', event => {
            commands.push(event.source === button ? event.command : 'wrong source');
          });
          button.click();
          if (open() || commands.length) return 'disabled';
          button.disabled = false;
          menu.addEventListener('command', event => event.preventDefault(), { once: true });
          button.click();
          if (open()) return 'canceled';
          button.click();
          if (!open()) return 'toggle open';
          button.click();
          if (open()) return 'toggle closed';
          button.command = 'SHOW-MENU';
          button.click();
          button.click();
          if (!open()) return 'show';
          button.command = 'hide-menu';
          button.click();
          if (open()) return 'hide';
          return commands.join(',');
        })()
    "#,
        )
        .unwrap();
    assert_eq!(
        result,
        "toggle-menu,toggle-menu,toggle-menu,show-menu,show-menu,hide-menu"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn label_activation_delegates_focus_but_clicks_the_form_associated_host() {
    let mut vm = new_rendered_test_vm(
        "https://label-delegates-focus.test/",
        r#"<!doctype html><body style="margin:0">
<label for="control"><span style="display:block;width:100px;height:40px">Name</span></label>
<name-field id="control"></name-field>"#,
    );
    vm.eval(
        r#"
customElements.define('name-field', class extends HTMLElement {
  static formAssociated = true;
  constructor() {
    super();
    this.attachShadow({mode:'open', delegatesFocus:true}).append(document.createElement('input'));
  }
});
const label = document.querySelector('label');
const host = label.control;
const input = host.shadowRoot.firstChild;
const events = [];
input.onfocus = () => events.push('focus');
input.onclick = () => events.push('inner click');
host.onclick = () => events.push(
  document.activeElement === host && host.shadowRoot.activeElement === input
    ? 'host click' : 'missing focus'
);
"#,
    )
    .unwrap();
    for event in ["mousedown", "mouseup"] {
        vm.dispatch_mouse_event_at_point(25.0, 20.0, event, 0, None, 0.0, 0.0)
            .unwrap();
    }
    assert_eq!(vm.eval("events.join(',')").unwrap(), "focus,host click");
    assert_eq!(
        vm.eval("input.blur(); host.tabIndex = 0; label.focus(); host.shadowRoot.activeElement === input")
            .unwrap(),
        "true"
    );
    assert_eq!(
        vm.eval("input.blur(); input.disabled = true; label.focus(); document.activeElement === document.body")
            .unwrap(),
        "true"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn select_picker_opens_after_uncanceled_label_activation() {
    let mut vm = new_rendered_test_vm(
        "https://select-label.test/",
        r#"<!doctype html><body style="margin:0">
          <label for="menu"><span style="display:block;width:100px;height:40px">Name</span></label>
          <select id="menu"><option>one<option>two</select><button>Other</button>"#,
    );
    vm.eval(
        r#"
        const label = document.querySelector('label');
        const menu = label.control;
        const other = document.querySelector('button');
        const opened = () => menu.matches(':open');
        const clicks = [];
        menu.addEventListener('click', () => clicks.push(opened()));
        label.click();
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("opened()").unwrap(), "false");
    for (setup, expected) in [
        ("label.onclick = e => e.preventDefault()", "false"),
        (
            "label.onclick = null; menu.onclick = e => e.preventDefault()",
            "false",
        ),
        ("menu.onclick = () => other.focus()", "false"),
        ("menu.onclick = () => menu.disabled = true", "false"),
        (
            "menu.onclick = null; menu.disabled = false; menu.size = 3",
            "false",
        ),
        ("menu.size = 1", "true"),
        (
            "menu.blur(); label.removeAttribute('for'); label.append(menu); menu.multiple = true",
            "true",
        ),
    ] {
        vm.eval(setup).unwrap();
        for event in ["mousedown", "mouseup"] {
            vm.dispatch_mouse_event_at_point(25.0, 20.0, event, 0, None, 0.0, 0.0)
                .unwrap();
        }
        assert_eq!(vm.eval("opened()").unwrap(), expected, "{setup}");
    }
    assert_eq!(
        vm.eval("clicks.length === 7 && clicks.every(open => !open)")
            .unwrap(),
        "true"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn label_activation_opens_the_base_select_picker_and_focuses_the_selected_option() {
    let mut vm = new_rendered_test_vm(
        "https://select-label.test/",
        r#"<!doctype html><style>
          select, select::picker(select) { appearance: base-select }
          label { display: block; width: 100px; height: 40px }
        </style><label for="menu">Name</label>
        <select id="menu"><button>Choose</button>
          <option>one</option><option selected>two</option>
        </select>"#,
    );
    vm.eval(
        r#"
        const label = document.querySelector('label');
        const menu = label.control;
        const opened = () => menu.matches(':open');
        label.click();
        menu.addEventListener('click', e => e.preventDefault(), {once:true});
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("opened()").unwrap(), "false");
    for expected in ["false", "true"] {
        for event in ["mousedown", "mouseup"] {
            vm.dispatch_mouse_event_at_point(25.0, 20.0, event, 0, None, 0.0, 0.0)
                .unwrap();
        }
        assert_eq!(vm.eval("opened()").unwrap(), expected);
    }
    assert_eq!(
        vm.eval("document.activeElement === menu.options[1] && menu.value === 'two'")
            .unwrap(),
        "true"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn select_picker_opens_on_uncanceled_primary_press_and_dismisses_outside() {
    let mut vm = new_rendered_test_vm(
        "https://select-press.test/",
        r#"<!doctype html><style>
          select { position:absolute; left:10px; top:10px; width:100px; height:40px }
          section { color: black }
          section:has(select:open) { color: green }
        </style><section><select><option>one<option>two</select></section>"#,
    );
    vm.eval(
        r#"
        const el = document.querySelector('select');
        const state = () => [el.matches(':open'), document.querySelector(':open') === el,
          getComputedStyle(el.parentNode).color === 'rgb(0, 128, 0)'].join(',');
        el.click();
        el.dispatchEvent(new MouseEvent('mousedown', {bubbles: true}));
        el.addEventListener('mousedown', e => e.preventDefault(), {once:true});
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "false,false,false");
    for (x, expected) in [
        (25.0, "false,false,false"),
        (25.0, "true,true,true"),
        (25.0, "false,false,false"),
        (25.0, "true,true,true"),
        (210.0, "false,false,false"),
    ] {
        for event in ["mousedown", "mouseup"] {
            vm.dispatch_mouse_event_at_point(x, 25.0, event, 0, None, 0.0, 0.0)
                .unwrap();
        }
        assert_eq!(vm.eval("state()").unwrap(), expected);
    }
}

#[cfg(feature = "devtools")]
#[test]
fn select_picker_commits_once_and_handles_escape_before_dialog() {
    let mut vm = new_parsed_test_vm(
        "https://select-keys.test/",
        "<!doctype html><dialog><select><option>A<optgroup disabled><option>B</optgroup><option>C</select><button>Next</button></dialog>",
    );
    vm.eval(r#"
        const dialog = document.querySelector('dialog'), el = dialog.querySelector('select');
        dialog.showModal();
        el.focus();
        const events = [];
        const state = () => [el.matches(':open'), el.value, dialog.open].join(',');
        for (const type of ['input','change','click']) el.addEventListener(type, () => events.push(type + ':' + state()));
    "#).unwrap();
    for (key, expected) in [
        (" ", "true,A,true"),
        ("ArrowDown", "true,A,true"),
        ("Enter", "false,C,true"),
        (" ", "true,C,true"),
        ("ArrowUp", "true,C,true"),
        ("Escape", "false,A,true"),
        (" ", "true,A,true"),
        ("End", "true,A,true"),
        ("Tab", "false,C,true"),
        (" ", "true,C,true"),
        ("Enter", "false,C,true"),
    ] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("state()").unwrap(), expected, "{key:?}");
    }
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        concat!(
            "input:false,C,true|change:false,C,true|click:false,C,true|",
            "input:false,A,true|change:false,A,true|",
            "input:false,C,true|change:false,C,true|click:false,C,true|",
            "click:false,C,true"
        )
    );
    assert_eq!(vm.eval("document.activeElement === el").unwrap(), "true");
    vm.dispatch_key_event("keydown", "Tab", "Tab", "", 0, false, false)
        .unwrap();
    assert_eq!(
        vm.eval("document.activeElement.localName").unwrap(),
        "button"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_picker_visibility_tracks_removal_and_state_preserving_moves() {
    let mut vm = new_rendered_test_vm(
        "https://select-picker.test/",
        r#"<!doctype html><style>select, select::picker(select) { appearance:base-select }</style>
        <select id="menu">
          <button><span id="caption">Choose</span></button>
          <optgroup label="Options"><option id="choice">One</option></optgroup>
          <option hidden>Three</option><option>Two</option>
          <button id="extra">More</button>
        </select><div id="destination"></div>"#,
    );
    vm.eval(
        r#"
        const menu = document.getElementById('menu');
        const visibility = () => [menu.matches(':open'), caption.checkVisibility(),
                                  choice.checkVisibility(), extra.checkVisibility()].join();
        menu.focus();
    "#,
    )
    .unwrap();
    let closed = "false,true,false,false";
    let open = "true,true,true,true";
    assert_eq!(vm.eval("visibility()").unwrap(), closed);
    vm.dispatch_key_event("keydown", " ", " ", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("visibility()").unwrap(), open);
    assert_eq!(
        vm.eval("destination.moveBefore(menu, null); visibility()")
            .unwrap(),
        open
    );
    assert_eq!(
        vm.eval("menu.remove(); document.body.append(menu); visibility()")
            .unwrap(),
        closed
    );
    vm.eval("menu.focus()").unwrap();
    vm.dispatch_key_event("keydown", "t", "KeyT", "t", 0, false, true)
        .unwrap();
    assert_eq!(vm.eval("menu.value").unwrap(), "Two");
    assert_eq!(vm.eval("visibility()").unwrap(), closed);
    assert_eq!(
        vm.eval("menu.size = 2; choice.checkVisibility()").unwrap(),
        "true"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_picker_navigates_without_committing_and_restores_focus() {
    let mut vm = new_rendered_test_vm(
        "https://select-picker.test/",
        r#"<!doctype html><style>select, select::picker(select) { appearance:base-select }</style>
        <select id="menu"><button>Choose</button>
        <option id="one">one</option><option id="two" selected>two</option>
        <optgroup disabled><option>blocked</option></optgroup><option hidden>hidden</option>
        <option id="three">three</option></select><button id="after">After</button>"#,
    );
    vm.eval(r#"
        const state = () => [menu.matches(':open'), document.activeElement.id, menu.value].join(',');
        const events = [];
        for (const type of ['input', 'change'])
            menu.addEventListener(type, () => events.push(type + ':' + state()));
        menu.focus();
        menu.addEventListener('keydown', e => e.preventDefault(), {once:true});
    "#).unwrap();
    for (key, expected) in [
        (" ", "false,menu,two"),
        (" ", "true,two,two"),
        ("ArrowDown", "true,three,two"),
        ("ArrowUp", "true,two,two"),
        ("Home", "true,one,two"),
        ("Escape", "false,menu,two"),
        (" ", "true,two,two"),
        ("End", "true,three,two"),
        ("Enter", "false,menu,three"),
        (" ", "true,three,three"),
        ("ArrowUp", "true,two,three"),
        ("Tab", "false,menu,three"),
    ] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("state()").unwrap(), expected, "{key}");
    }
    assert_eq!(
        vm.eval("events.join('|')").unwrap(),
        "input:true,three,three|change:true,three,three"
    );
    // Closed pickers retain the select's normal arrow navigation.
    vm.dispatch_key_event("keydown", "ArrowUp", "ArrowUp", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "false,menu,two");
    vm.dispatch_key_event("keydown", "h", "KeyH", "h", 0, false, true)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "false,menu,two");
    vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
        .unwrap();
    vm.eval("one.focus(); menu.addEventListener('input', () => after.focus())")
        .unwrap();
    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "false,after,one");
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_picker_navigates_along_its_own_block_axis() {
    let mut vm = new_rendered_test_vm(
        "https://select-picker.test/",
        r#"<!doctype html><style>
          select, select::picker(select) { appearance: base-select }
          select::picker(select) { writing-mode: var(--axis) }
        </style>
        <select id="menu">
          <option id="a" selected>A</option><option disabled>skip</option>
          <option id="b">B</option><option hidden>skip</option><option id="c">C</option>
        </select>"#,
    );
    vm.eval(r#"
        const events = [];
        for (const name of ['input', 'change']) menu.addEventListener(name, () => events.push(name));
        const state = () => [menu.matches(':open'), document.activeElement.id, menu.value].join(',');
        menu.focus();
    "#).unwrap();
    for (mode, next, previous) in [
        ("vertical-lr", "ArrowRight", "ArrowLeft"),
        ("vertical-rl", "ArrowLeft", "ArrowRight"),
        ("sideways-lr", "ArrowRight", "ArrowLeft"),
        ("sideways-rl", "ArrowLeft", "ArrowRight"),
    ] {
        vm.eval(&format!("menu.style.setProperty('--axis', '{mode}')"))
            .unwrap();
        for (key, expected) in [
            (" ", "true,a,A"),
            (next, "true,b,A"),
            ("ArrowDown", "true,c,A"),
            (previous, "true,b,A"),
            ("ArrowUp", "true,a,A"),
            ("Escape", "false,menu,A"),
        ] {
            vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
                .unwrap();
            assert_eq!(vm.eval("state()").unwrap(), expected, "{mode} {key}");
        }
    }
    assert_eq!(vm.eval("events.length").unwrap(), "0");
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_picker_waits_for_option_activation_after_the_select_regains_focus() {
    let mut vm = new_rendered_test_vm(
        "https://select-picker.test/",
        r#"<!doctype html><style>select, select::picker(select) { appearance:base-select }</style>
        <select id="menu"><option id="a">Apple</option><option id="b">Berry</option>
        <option id="c" value="Apple">Cherry</option></select>"#,
    );
    vm.eval(r#"
        const events = [];
        for (const name of ['input', 'change'])
            menu.addEventListener(name, () => events.push(name + ':' + menu.selectedIndex));
        const state = () => [menu.matches(':open'), document.activeElement.id, menu.selectedIndex].join(',');
        menu.focus();
    "#).unwrap();
    vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "true,a,0");
    vm.eval("menu.focus()").unwrap();
    for key in ["ArrowDown", "End", "ArrowUp", "Home", "Enter"] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("state()").unwrap(), "true,menu,0", "{key}");
    }
    vm.dispatch_key_event("keydown", "b", "KeyB", "b", 0, false, true)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "true,b,0");
    assert_eq!(vm.eval("events.length").unwrap(), "0");
    vm.dispatch_key_event("keydown", "Enter", "Enter", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "false,menu,1");
    assert_eq!(vm.eval("events.join(',')").unwrap(), "input:1,change:1");
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_multiple_picker_toggles_options_without_closing() {
    let mut vm = new_rendered_test_vm(
        "https://select-picker.test/",
        r#"<!doctype html><style>select, select::picker(select) { appearance: base-select }</style>
        <select id="menu" multiple size="1" required>
          <option id="a">A</option><option disabled>skip</option><option id="b">B</option>
        </select>"#,
    );
    vm.eval(
        r#"
        const menu = document.querySelector("select");
        const choices = () => Array.from(menu.selectedOptions, o => o.value).join("");
        const events = [];
        for (const type of ["input", "change"]) {
            menu.addEventListener(type, () => events.push(type + ":" + choices()));
        }
        menu.focus();
    "#,
    )
    .unwrap();
    for (key, target, selected) in [
        (" ", "a", ""),
        (" ", "a", "A"),
        ("ArrowRight", "a", "A"),
        ("ArrowDown", "b", "A"),
        ("ArrowLeft", "b", "A"),
        (" ", "b", "AB"),
        (" ", "b", "A"),
        ("ArrowUp", "a", "A"),
        ("Enter", "a", ""),
        ("Escape", "menu", ""),
    ] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("document.activeElement.id").unwrap(),
            target,
            "{key}"
        );
        assert_eq!(vm.eval("choices()").unwrap(), selected, "{key}");
        assert_eq!(
            vm.eval("menu.matches(':open')").unwrap(),
            (key != "Escape").to_string(),
            "{key}"
        );
        assert_eq!(
            vm.eval("menu.validity.valueMissing").unwrap(),
            selected.is_empty().to_string(),
            "{key}"
        );
    }
    assert_eq!(
        vm.eval("events.join(',')").unwrap(),
        "input:A,change:A,input:AB,change:AB,input:A,change:A,input:,change:"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_picker_closes_only_for_unrelated_auto_popovers() {
    let mut vm = new_rendered_test_vm(
        "https://select-picker.test/",
        r#"<!doctype html><style>
          select, select::picker(select) { appearance: base-select }
          section { color: black }
          section:has(> select:open) { color: green }
        </style>
        <section><select id="menu"><button>Pick</button>
          <option id="one">one</option><option id="two">two</option>
        </select></section>
        <div id="popup" popover></div>"#,
    );
    vm.eval(
        r#"
        const menu = document.querySelector("select");
        const popup = document.getElementById("popup");
        const state = () => [
            menu.matches(":open"), document.activeElement.id, menu.value,
            getComputedStyle(menu.parentNode).color === "rgb(0, 128, 0)"
        ].join(",");
        menu.focus();
    "#,
    )
    .unwrap();
    for key in [" ", "ArrowDown"] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
    }
    vm.eval(
        r#"
        popup.addEventListener("beforetoggle", e => e.preventDefault(), {once:true});
        popup.showPopover();
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "true,two,one,true");
    for show in [
        "popup.popover = 'manual'; popup.showPopover()",
        "popup.popover = 'hint'; popup.showPopover()",
        "popup.popover = 'auto'; popup.showPopover({source: menu.options[1]})",
        "menu.append(popup); popup.showPopover()",
    ] {
        vm.eval(show).unwrap();
        assert_eq!(
            vm.eval("popup.matches(':popover-open')").unwrap(),
            "true",
            "{show}"
        );
        assert_eq!(vm.eval("state()").unwrap(), "true,two,one,true", "{show}");
        vm.eval("popup.hidePopover()").unwrap();
    }
    vm.eval(
        r#"
        document.body.append(popup);
        let before;
        popup.addEventListener("beforetoggle", () => before = state(), {once:true});
        let restored = false;
        menu.addEventListener("focus", () => restored = true, {once:true});
        popup.showPopover();
        const after = state();
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("before").unwrap(), "true,two,one,true");
    assert_eq!(vm.eval("after").unwrap(), "false,two,one,false");
    assert_eq!(vm.eval("String(restored)").unwrap(), "false");
    vm.eval("popup.hidePopover(); menu.focus()").unwrap();
    vm.dispatch_key_event("keydown", " ", " ", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "true,one,one,true");
    vm.eval("popup.showPopover({source: menu.firstElementChild})")
        .unwrap();
    assert_eq!(vm.eval("String(menu.matches(':open'))").unwrap(), "false");
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_picker_tabs_through_controls_and_navigates_from_nested_buttons() {
    let mut vm = new_rendered_test_vm(
        "https://select-picker.test/",
        r#"<!doctype html><style>select, select::picker(select) { appearance:base-select }</style>
        <select id="menu"><button id="invoker">Choose</button>
          <a id="link" href='#help'>help</a><option id="a" selected>A</option>
          <button id="skip" disabled>skip</button>
          <option id="b" value="B"><button id="inner">more</button></option>
          <optgroup><option id="c">C</option></optgroup>
        </select><button id="after">After</button>"#,
    );
    vm.eval(r#"
        const state = () => [menu.matches(':open'), document.activeElement.id, menu.value].join(',');
        menu.focus();
    "#).unwrap();
    for (key, modifiers, expected) in [
        (" ", 0, "true,link,A"),
        ("Tab", 0, "true,a,A"),
        ("Tab", 0, "true,b,A"),
        ("Tab", 0, "true,inner,A"),
        ("Tab", 8, "true,b,A"),
        ("Tab", 0, "true,inner,A"),
        ("ArrowDown", 0, "true,c,A"),
        (" ", 0, "false,menu,C"),
        ("Tab", 0, "false,after,C"),
        ("Tab", 8, "false,menu,C"),
    ] {
        vm.dispatch_key_event("keydown", key, key, "", modifiers, false, false)
            .unwrap();
        assert_eq!(vm.eval("state()").unwrap(), expected, "{key}");
    }
    vm.eval("link.remove(); inner.remove()").unwrap();
    for (key, expected) in [(" ", "true,c,C"), ("Tab", "false,menu,C")] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("state()").unwrap(), expected, "{key}");
    }
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_picker_press_focuses_an_option_only_when_the_picker_opts_in() {
    let mut vm = new_rendered_test_vm(
        "https://select-picker.test/",
        r#"<!doctype html><style>
        select { appearance:base-select; position:absolute; left:10px; top:10px; width:100px; height:40px }
        .custom::picker(select) { appearance:base-select }
        </style><select id="menu" class="custom">
        <option disabled selected>disabled</option><option id="alpha">alpha</option><option id="bravo">bravo</option>
        </select>"#,
    );
    vm.eval(r#"
        const state = () => [menu.matches(':open'), document.activeElement.id, menu.value].join(',');
        const focused = [];
        menu.addEventListener('focusin', e => focused.push(e.target.id));
    "#).unwrap();
    for event in ["mousedown", "mouseup"] {
        vm.dispatch_mouse_event_at_point(25.0, 25.0, event, 0, None, 0.0, 0.0)
            .unwrap();
    }
    assert_eq!(vm.eval("focused.join(',')").unwrap(), "alpha");
    assert_eq!(
        vm.eval("bravo.click(); state()").unwrap(),
        "true,alpha,disabled"
    );
    vm.dispatch_key_event("keydown", "b", "KeyB", "b", 0, false, true)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "true,bravo,disabled");
    vm.dispatch_key_event("keydown", "Escape", "Escape", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "false,menu,disabled");
    vm.eval("menu.className = ''").unwrap();
    vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
        .unwrap();
    assert_eq!(vm.eval("state()").unwrap(), "true,menu,disabled");
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_listbox_has_one_tab_stop_and_activates_only_on_request() {
    let mut vm = new_rendered_test_vm(
        "https://listbox.test/",
        r#"<!doctype html><style>select { appearance: base-select }</style>
        <button id=before></button><select multiple>
        <option id=a>A</option><optgroup disabled><option selected>B</option></optgroup>
        <option id=c selected>C</option><option hidden>D</option><option id=e>E</option>
        </select><select multiple disabled><option>Disabled</option></select><button id=after></button>"#,
    );
    vm.eval(
        r#"
        const list = document.querySelector('select');
        const events = [];
        for (const name of ['input', 'change'])
            list.addEventListener(name, () => events.push(name + list.selectedOptions.length));
        before.focus();
        list.focus();
        list.options[1].focus();
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("document.activeElement.id").unwrap(), "before");
    for (key, modifiers, target, selected) in [
        ("Tab", 0, "c", "BC"),
        ("ArrowDown", 0, "e", "BC"),
        ("ArrowDown", 0, "e", "BC"),
        ("Tab", 0, "after", "BC"),
        ("Tab", 8, "c", "BC"),
        ("ArrowUp", 0, "a", "BC"),
        (" ", 0, "a", "ABC"),
        ("Enter", 0, "a", "BC"),
        ("Tab", 8, "before", "BC"),
    ] {
        vm.dispatch_key_event("keydown", key, key, "", modifiers, false, false)
            .unwrap();
        assert_eq!(
            vm.eval("document.activeElement.id").unwrap(),
            target,
            "{key}"
        );
        assert_eq!(
            vm.eval("Array.from(list.selectedOptions, o => o.value).join('')")
                .unwrap(),
            selected,
            "{key}"
        );
    }
    assert_eq!(
        vm.eval("events.join(',')").unwrap(),
        "input3,change3,input2,change2"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn base_select_listbox_type_ahead_moves_focus_and_single_selection_can_be_cleared() {
    let mut vm = new_rendered_test_vm(
        "https://listbox.test/",
        r#"<!doctype html><select size=4 style="appearance:base-select">
        <option id=one selected>one<option disabled>ten<option id=two>two<option id=three>three<option id=hat>hat</select>"#,
    );
    vm.eval(
        r#"
        const list = document.querySelector('select');
        one.focus();
        one.click();
        list.addEventListener('keypress', e => e.preventDefault(), {once:true});
    "#,
    )
    .unwrap();
    for (key, target) in [("t", "one"), ("t", "two"), ("h", "three")] {
        vm.dispatch_key_event("keydown", key, "", key, 0, false, true)
            .unwrap();
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), target);
        assert_eq!(vm.eval("list.value").unwrap(), "one");
    }
    vm.eval("list.addEventListener('keydown', e => e.preventDefault(), {once:true})")
        .unwrap();
    for (key, target, value) in [
        ("Home", "three", "one"),
        (" ", "three", "three"),
        ("Enter", "three", ""),
        ("End", "hat", ""),
        ("Home", "one", ""),
    ] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), target);
        assert_eq!(vm.eval("list.value").unwrap(), value);
    }
    vm.eval("two.addEventListener('focus', () => one.focus())")
        .unwrap();
    for (key, target) in [("t", "one"), ("h", "hat")] {
        vm.dispatch_key_event("keydown", key, "", key, 0, false, true)
            .unwrap();
        assert_eq!(vm.eval("document.activeElement.id").unwrap(), target);
    }
    assert_eq!(
        vm.eval("list.size = 1; list.focus(); document.activeElement === list")
            .unwrap(),
        "true"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn select_closed_navigation_follows_writing_mode_and_respects_keydown() {
    let mut vm = new_rendered_test_vm(
        "https://select-navigation.test/",
        "<!doctype html><select><option disabled>A<option>B<optgroup disabled><option>C</optgroup><option>D<option disabled>E</select>",
    );
    vm.eval(
        r#"
        const el = document.querySelector('select');
        el.focus();
        const events = [];
        for (const name of ['input', 'change', 'click'])
            el.addEventListener(name, () => events.push(name + el.value));
        el.addEventListener('keydown', e => e.preventDefault(), {once:true});
    "#,
    )
    .unwrap();
    for (mode, key, modifiers, expected) in [
        ("horizontal-tb", "End", 0, "B"),
        ("horizontal-tb", "ArrowDown", 2, "B"),
        ("horizontal-tb", "End", 0, "D"),
        ("horizontal-tb", "End", 0, "D"),
        ("horizontal-tb", "Home", 0, "B"),
        ("vertical-lr", "ArrowRight", 0, "D"),
        ("vertical-lr", "ArrowRight", 0, "D"),
        ("vertical-lr", "ArrowLeft", 0, "B"),
        ("vertical-rl", "ArrowLeft", 0, "D"),
        ("vertical-rl", "ArrowRight", 0, "B"),
    ] {
        vm.eval(&format!("el.style.writingMode = '{mode}'"))
            .unwrap();
        vm.dispatch_key_event("keydown", key, key, "", modifiers, false, false)
            .unwrap();
        assert_eq!(vm.eval("el.value").unwrap(), expected, "{mode} {key}");
        assert_eq!(vm.eval("el.matches(':open')").unwrap(), "false");
    }
    assert_eq!(
        vm.eval("events.join(',')").unwrap(),
        ["inputD,changeD,inputB,changeB"; 3].join(",")
    );
}

#[test]
fn select_show_picker_keeps_focus_and_observes_control_lifetime() {
    let mut vm = new_rendered_test_vm(
        "https://select-picker.test/",
        "<!doctype html><button>Focus</button><fieldset><select><option>A</select></fieldset><select><option>B</select>",
    );
    vm.eval(
        r#"
        const [el, other] = document.querySelectorAll('select');
        const button = document.querySelector('button');
        const fieldset = document.querySelector('fieldset');
        const open = () => el.matches(':open');
        button.focus();
    "#,
    )
    .unwrap();
    for (setup, check) in [
        ("", "open() && document.activeElement === button"),
        ("", "open() && !other.matches(':open')"),
        ("", "(el.focus(), button.focus(), !open())"),
        ("", "(fieldset.disabled = true, !open())"),
        (
            "fieldset.disabled = false",
            "(el.remove(), fieldset.append(el), !open())",
        ),
        ("", "(el.multiple = true, !open())"),
        ("", "!open()"),
        ("el.multiple = false; el.size = 3", "!open()"),
        ("el.size = 1", "open()"),
    ] {
        vm.eval(setup).unwrap();
        let mut host = vm._context_host.borrow_mut();
        let document = host
            .window_document_handle_for_dispatch_scope(
                crate::native_bridge::OwnerDispatchScope::Top,
            )
            .unwrap();
        host.notify_input_user_activation(document);
        drop(host);
        vm.eval("open() ? other.showPicker() : el.showPicker()")
            .unwrap();
        assert_eq!(vm.eval(check).unwrap(), "true", "{check}");
    }
}

#[cfg(feature = "devtools")]
#[test]
fn select_arrows_skip_disabled_choices_from_implicit_and_empty_selection() {
    let mut vm = new_parsed_test_vm(
        "https://select-arrows.test/",
        "<!doctype html><select><option disabled>A<option>B<optgroup disabled><option>C</optgroup><option>D</select>",
    );
    vm.eval("const el = document.querySelector('select'); el.focus(); const events = []; for (const name of ['input', 'change']) el.addEventListener(name, () => events.push(name + el.selectedIndex));").unwrap();
    assert_eq!(vm.eval("el.selectedIndex").unwrap(), "1");
    for key in ["ArrowDown", "ArrowDown", "ArrowUp"] {
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
    }
    assert_eq!(
        vm.eval("events.join(',')").unwrap(),
        "input3,change3,input1,change1"
    );
    for (key, expected) in [("ArrowDown", "1"), ("ArrowUp", "3")] {
        vm.eval("el.selectedIndex = -1").unwrap();
        vm.dispatch_key_event("keydown", key, key, "", 0, false, false)
            .unwrap();
        assert_eq!(vm.eval("el.selectedIndex").unwrap(), expected);
    }
}

#[test]
fn button_commands_validate_targets_and_apply_popover_actions_once() {
    let mut vm = new_storage_test_vm("https://button-command-activation.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const container = document.createElement('div');
  const popover = document.createElement('div');
  popover.id = 'command-popover';
  popover.setAttribute('popover', '');
  const button = document.createElement('button');
  button.type = 'button';
  button.setAttribute('commandfor', popover.id);
  container.append(popover, button);
  host.appendChild(container);

  const states = [];
  button.command = 'toggle-popover';
  button.click();
  states.push(popover.matches(':popover-open'));
  button.click();
  states.push(popover.matches(':popover-open'));

  button.command = 'show-popover';
  button.click();
  states.push(popover.matches(':popover-open'));
  button.click();
  states.push(popover.matches(':popover-open'));
  popover.hidePopover();

  popover.addEventListener('command', event => event.preventDefault(), { once: true });
  button.click();
  states.push(popover.matches(':popover-open'));

  popover.addEventListener('command', () => {
    button.command = 'hide-popover';
  }, { once: true });
  button.command = 'show-popover';
  button.click();
  states.push(popover.matches(':popover-open'));

  popover.addEventListener('command', event => event.preventDefault(), { once: true });
  button.command = 'hide-popover';
  button.click();
  states.push(popover.matches(':popover-open'));
  button.click();
  states.push(popover.matches(':popover-open'));

  let invalidEvents = 0;
  const recordInvalidEvent = () => invalidEvents++;
  popover.addEventListener('command', recordInvalidEvent);
  button.setAttribute('command', 'not-a-command');
  button.click();
  const invalidCommandIgnored = invalidEvents === 0;
  popover.removeEventListener('command', recordInvalidEvent);

  const plainTarget = document.createElement('div');
  plainTarget.id = 'plain-command-target';
  container.appendChild(plainTarget);
  let plainEvent = null;
  plainTarget.addEventListener('command', event => plainEvent = event);
  button.setAttribute('commandfor', plainTarget.id);
  button.command = 'show-popover';
  button.click();

  const svgTarget = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svgTarget.id = 'svg-command-target';
  container.appendChild(svgTarget);
  const svgCommands = [];
  svgTarget.addEventListener('command', event => svgCommands.push(event.command));
  button.setAttribute('commandfor', svgTarget.id);
  button.command = '--MiXeD';
  button.click();
  button.command = 'show-popover';
  button.click();

  button.setAttribute('commandfor', popover.id);
  button.command = 'show-popover';
  let disconnectedSafe = true;
  popover.addEventListener('command', () => popover.remove(), { once: true });
  try {
    button.click();
  } catch {
    disconnectedSafe = false;
  }

  const targetActionPopover = document.createElement('div');
  targetActionPopover.id = 'target-action-popover';
  targetActionPopover.setAttribute('popover', '');
  const targetActionButton = document.createElement('button');
  targetActionButton.setAttribute('popovertarget', targetActionPopover.id);
  targetActionButton.setAttribute('popovertargetaction', 'show');
  container.append(targetActionPopover, targetActionButton);
  targetActionButton.click();
  const targetActionStates = [targetActionPopover.matches(':popover-open')];
  targetActionButton.click();
  targetActionStates.push(targetActionPopover.matches(':popover-open'));
  targetActionButton.setAttribute('popovertargetaction', 'hide');
  targetActionButton.click();
  targetActionStates.push(targetActionPopover.matches(':popover-open'));

  return JSON.stringify({
    states,
    invalidCommandIgnored,
    plainEvent: [plainEvent instanceof CommandEvent, plainEvent.command,
                 plainEvent.source === button],
    svgCommands,
    disconnectedSafe,
    disconnectedOpen: popover.matches(':popover-open'),
    targetActionStates,
  });
})()
"#,
        )
        .expect("button command activation probe should evaluate");

    assert_eq!(
        result,
        r#"{"states":[true,false,true,true,false,true,true,false],"invalidCommandIgnored":true,"plainEvent":[true,"show-popover",true],"svgCommands":["--MiXeD"],"disconnectedSafe":true,"disconnectedOpen":false,"targetActionStates":[true,true,false]}"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn space_activates_a_focused_editable_control_but_types_in_a_nested_editor() {
    let mut vm = new_parsed_test_vm(
        "https://space-activation.test/",
        r#"<!doctype html>
        <button contenteditable>AB</button>
        <details><summary contenteditable>AB</summary></details>
        <button><span contenteditable>AB</span></button>"#,
    );
    vm.eval(
        r#"
        const events = [];
        for (const type of ['keypress', 'beforeinput', 'input', 'click']) {
            document.addEventListener(type, () => events.push(type));
        }
        function placeCaret(selector) {
            events.length = 0;
            const target = document.querySelector(selector);
            target.focus();
            getSelection().collapse(target.firstChild, 1);
        }
        "#,
    )
    .unwrap();
    for target in ["button", "summary", "span"] {
        vm.eval(&format!("placeCaret('{target}')")).unwrap();
        if target == "summary" {
            vm.dispatch_key_event("keydown", " ", "Space", "", 0, false, false)
                .unwrap();
            vm.dispatch_key_event("keypress", " ", "Space", " ", 0, false, true)
                .unwrap();
        } else {
            vm.dispatch_key_event("keydown", " ", "Space", " ", 0, false, true)
                .unwrap();
        }
        vm.dispatch_key_event("keyup", " ", "Space", "", 0, false, false)
            .unwrap();
        let actual = vm
            .eval(&format!(
                "JSON.stringify([document.querySelector('{target}').textContent, events])"
            ))
            .unwrap();
        let expected = if target == "span" {
            r#"["A B",["keypress","beforeinput","input"]]"#
        } else {
            r#"["AB",["keypress","click"]]"#
        };
        assert_eq!(actual, expected, "{target}");
    }
    assert_eq!(
        vm.eval("document.querySelector('details').open").unwrap(),
        "true"
    );
}

#[test]
fn click_uses_the_original_link_path_and_resolves_href_after_listeners() {
    let mut vm = new_parsed_test_vm(
        "https://link-click.test/",
        r##"<!doctype html><a id="outer" href="#outer"></a><a id="other" href="#other"></a>"##,
    );
    let result = vm.eval(r##"
(() => {
  const outer = document.getElementById('outer');
  const other = document.getElementById('other');
  const results = [];
  for (const mode of ['click', 'dispatch', 'nonbubbling']) {
    for (const change of ['gain', 'lose', 'cancel']) {
      history.replaceState(null, '', location.pathname);
      const inner = document.createElement('a');
      const button = document.createElement('button');
      inner.append(button);
      outer.replaceChildren(inner);
      if (change === 'lose') inner.href = '#inner';
      button.onclick = e => {
        other.append(button);
        if (change === 'gain') inner.href = '#inner';
        if (change === 'lose') inner.removeAttribute('href');
        if (change === 'cancel') e.preventDefault();
      };
      if (mode === 'click') button.click();
      else button.dispatchEvent(new MouseEvent('click', {bubbles: mode === 'dispatch', cancelable: true}));
      results.push(location.hash);
    }
  }
  return JSON.stringify(results);
})()
"##).unwrap();
    assert_eq!(
        result,
        r##"["#inner","#outer","","#inner","#outer","","","",""]"##
    );
}

#[test]
fn editable_html_links_dispatch_click_without_following_the_href() {
    let mut vm = new_parsed_test_vm(
        "https://editable-link.test/",
        r##"<!doctype html><div><a href="#go"><span>link</span></a><map><area href="#go"></map></div>"##,
    );
    let result = vm
        .eval(
            r##"
(() => {
  const box = document.querySelector('div');
  const link = box.querySelector('a');
  const child = link.firstChild;
  const area = box.querySelector('area');
  const failures = [];
  function check(label, target, follows, listener = () => {}) {
    history.replaceState(null, '', location.pathname);
    let clicks = 0;
    target.onclick = () => {
      clicks++;
      listener();
    };
    target.click();
    if (clicks !== 1 || location.hash !== (follows ? '#go' : ''))
      failures.push([label, clicks, location.hash]);
  }
  link.contentEditable = 'true';
  check('editable link', link, false);
  child.contentEditable = 'false';
  check('non-editable descendant', child, false);
  link.contentEditable = 'inherit';
  box.contentEditable = 'plaintext-only';
  check('inherited plaintext', link, false);
  check('editable area', area, false);
  link.contentEditable = 'false';
  check('non-editable link', child, true);
  check('made editable during click', child, false, () => link.contentEditable = 'true');
  check('made read-only during click', child, true, () => link.contentEditable = 'false');
  link.contentEditable = 'inherit';
  check('detached during click', link, true, () => link.remove());
  return JSON.stringify(failures);
})()
"##,
        )
        .unwrap();
    assert_eq!(result, "[]");
}

#[test]
fn nested_controls_recompute_activation_after_click_listeners() {
    let mut vm = new_parsed_test_vm(
        "https://link-control.test/",
        r##"<!doctype html><form><a id="link" href="#link"></a></form><input type="checkbox" id="box"><div id="target"></div>"##,
    );
    let result = vm
        .eval(
            r##"
(() => {
  const link = document.getElementById('link');
  const box = document.getElementById('box');
  const events = [];
  document.forms[0].onsubmit = e => { e.preventDefault(); events.push('submit'); };
  document.getElementById('target').addEventListener('command', () => events.push('command'));
  for (const dispatch of [false, true]) {
    for (const [markup, change] of [
      ['<button type=button>go</button>', b => b.type = 'submit'],
      ['<button type=submit>go</button>', b => b.type = 'button'],
      ['<input type=checkbox>', () => {}],
      ['<input type=checkbox>', b => b.type = 'button'],
      ['<button commandfor=target command=--run>go</button>', () => {}],
      ['<label>check</label>', l => l.htmlFor = 'box'],
      ['<label for=box>check</label>', l => l.htmlFor = ''],
      ['<label for=box><a href="#inner">check</a></label>', a => a.removeAttribute('href')],
      ['<button type=button commandfor=target command=--run>go</button>', () => {}],
    ]) {
      history.replaceState(null, '', location.pathname);
      link.innerHTML = markup;
      box.checked = false;
      const control = link.querySelector('a') || link.firstChild;
      control.onclick = () => change(control);
      if (dispatch) control.dispatchEvent(new MouseEvent('click', {bubbles:true, cancelable:true}));
      else control.click();
      events.push(location.hash || (box.checked || control.checked ? 'checked' : 'none'));
    }
  }
  return events.join(',');
})()
"##,
        )
        .unwrap();
    let expected = "submit,none,#link,checked,#link,#link,checked,#link,checked,command,#link";
    assert_eq!(result, format!("{expected},{expected}"));
}

#[test]
fn click_on_a_labels_own_button_does_not_also_activate_a_link() {
    let mut vm = new_parsed_test_vm(
        "https://label-link.test/",
        r#"<!doctype html><input id="other" type="checkbox">"#,
    );
    let result = vm.eval(r##"
(() => {
  const other = document.getElementById('other');
  const results = [];
  for (const tag of ['a', 'area']) {
    const link = document.body.appendChild(document.createElement(tag));
    link.href = '#link';
    const label = link.appendChild(document.createElement('label'));
    const button = label.appendChild(document.createElement('button'));
    button.type = 'button';
    const child = button.appendChild(document.createElement('span'));
    for (const target of [button, child]) {
      for (const dispatch of [false, true]) {
        for (const association of ['implicit', 'other']) {
          history.replaceState(null, '', location.pathname);
          label.removeAttribute('for');
          let clicks = 0;
          button.onclick = () => {
            ++clicks;
            if (association === 'other') label.htmlFor = 'other';
          };
          if (dispatch) target.dispatchEvent(new MouseEvent('click', {bubbles: true, cancelable: true}));
          else target.click();
          results.push([clicks, other.checked, location.hash].join(':'));
        }
      }
    }
    link.remove();
  }
  return results.join(',');
})()
"##).unwrap();
    assert_eq!(result, ["1:false:,1:false:#link"; 8].join(","));
}

#[test]
fn media_commands_dispatch_before_acting_on_the_live_playback_state() {
    let mut vm = new_parsed_test_vm(
        "https://media-command.test/",
        r#"<!doctype html><button type="button" commandfor="player"></button>"#,
    );
    let result = vm.eval(r#"
    (() => {
        const button = document.querySelector("button");
        for (const tag of ["audio", "video"]) {
            const media = document.createElement(tag);
            media.id = "player";
            document.body.append(media);
            const events = [];
            media.addEventListener("command", e => events.push([e.command, e.source === button, e.cancelable]));
            const invoke = command => {
                button.command = command.toUpperCase();
                button.click();
                const event = events.shift();
                if (button.command !== command || !event || event.join() !== command + ",true,true" || events.length)
                    throw Error(tag + " dispatch: " + command);
            };
            media.addEventListener("command", e => e.preventDefault(), {once: true});
            invoke("play");
            if (!media.paused) return tag + " canceled play";
            invoke("play");
            if (media.paused) return tag + " play";
            media.addEventListener("command", () => media.pause(), {once: true});
            invoke("play-pause");
            if (media.paused) return tag + " toggle after listener paused";
            invoke("pause");
            if (!media.paused) return tag + " pause";
            media.addEventListener("command", () => media.muted = true, {once: true});
            invoke("toggle-muted");
            if (media.muted) return tag + " toggle after listener muted";
            media.addEventListener("command", () => media.remove(), {once: true});
            invoke("play");
            if (!media.paused) return tag + " disconnected";
        }
        const other = document.createElement("div");
        other.id = "player";
        document.body.append(other);
        let commands = 0;
        other.addEventListener("command", () => ++commands);
        button.click();
        return commands ? "unexpected command on div" : "ok";
    })()
    "#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn click_activation_target_survives_listener_tree_mutations() {
    for dispatch in [false, true] {
        for (mutation, expected) in [
            ("branch.remove()", vec!["owner:first"]),
            ("second.appendChild(branch)", vec!["owner:first"]),
            ("first.replaceChildren()", vec!["owner:first"]),
            ("first.type = 'button'", vec![]),
            ("first.disabled = true", vec![]),
            ("event.preventDefault(); branch.remove()", vec![]),
            ("first.remove()", vec![]),
            ("first.setAttribute('form', 'other')", vec!["other:first"]),
        ] {
            let mut vm = new_parsed_test_vm(
                "https://click-activation-target.test/",
                r#"<!doctype html><form id="owner"><button id="first"><span id="branch"><span id="child">click</span></span></button></form>
<form id="other"><button id="second">other</button></form>"#,
            );
            let result = vm
                .eval(&format!(
                    r#"(() => {{
const first = document.getElementById('first');
const second = document.getElementById('second');
const branch = document.getElementById('branch');
const child = document.getElementById('child');
const submits = [];
for (const form of document.forms) form.addEventListener('submit', event => {{
  event.preventDefault(); submits.push(form.id + ':' + event.submitter.id);
}});
first.addEventListener('click', event => {{ {mutation}; }});
if ({dispatch}) child.dispatchEvent(new MouseEvent('click', {{bubbles:true,cancelable:true}}));
else child.click();
return JSON.stringify(submits);
}})()"#
                ))
                .expect("activation must retain the original button and read its live form state");
            assert_eq!(
                serde_json::from_str::<Vec<String>>(&result).unwrap(),
                expected,
                "dispatch={dispatch}, mutation={mutation}"
            );
        }
    }
}

#[test]
fn unassociated_label_leaves_the_click_for_its_enclosing_button() {
    let mut vm = new_parsed_test_vm(
        "https://label-in-button.test/",
        r#"<!doctype html>
        <button popovertarget="panel"><label><span>Open</span></label></button>
        <div popover id="panel"></div>
        <input type="checkbox" id="box">"#,
    );
    let result = vm
        .eval(
            r#"(() => {
        const label = document.querySelector('label');
        const child = label.firstElementChild;
        const panel = document.getElementById('panel');
        const box = document.getElementById('box');
        const open = () => panel.matches(':popover-open');
        label.click();
        const direct = open();
        panel.hidePopover();

        label.htmlFor = 'box';
        label.addEventListener('click', () => label.removeAttribute('for'), {once: true});
        child.dispatchEvent(new MouseEvent('click', {bubbles: true, cancelable: true}));
        const removed = open();
        panel.hidePopover();

        label.addEventListener('click', e => e.preventDefault(), {once: true});
        child.click();
        return JSON.stringify({direct, removed, canceled: open(), checked: box.checked});
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"{"direct":true,"removed":true,"canceled":false,"checked":false}"#
    );
}

#[test]
fn click_activation_label_retains_identity_and_resolves_control_after_listeners() {
    for dispatch in [false, true] {
        for initial_for in ["first", "missing"] {
            let mut vm = new_parsed_test_vm(
                "https://click-activation-label.test/",
                &format!(
                    r#"<!doctype html><label id="label" for="{initial_for}"><span id="child">click</span></label>
<input id="first" type="checkbox"><input id="second" type="checkbox">"#
                ),
            );
            let result = vm
                .eval(&format!(
                    r#"(() => {{
const label = document.getElementById('label');
const child = document.getElementById('child');
const first = document.getElementById('first');
const second = document.getElementById('second');
const clicks = [];
first.addEventListener('click', () => clicks.push('first'));
second.addEventListener('click', () => clicks.push('second'));
label.addEventListener('click', () => {{ child.remove(); label.htmlFor = 'second'; }});
if ({dispatch}) child.dispatchEvent(new MouseEvent('click', {{bubbles:true,cancelable:true}}));
else child.click();
return JSON.stringify({{first:first.checked,second:second.checked,clicks}});
}})()"#
                ))
                .expect("label activation must use the original label's new associated control");
            assert_eq!(
                result, r#"{"first":false,"second":true,"clicks":["second"]}"#,
                "dispatch={dispatch}, initial_for={initial_for}"
            );
        }
    }
}

#[test]
fn click_activation_does_not_acquire_an_ancestor_inserted_by_a_listener() {
    for dispatch in [false, true] {
        let mut vm = new_parsed_test_vm(
            "https://click-activation-inserted-ancestor.test/",
            r#"<!doctype html><form><span id="child">click</span><button id="button">submit</button></form>"#,
        );
        let result = vm
            .eval(&format!(
                r#"(() => {{
const child = document.getElementById('child');
const button = document.getElementById('button');
let submits = 0;
document.forms[0].addEventListener('submit', event => {{ event.preventDefault(); submits++; }});
child.addEventListener('click', () => button.appendChild(child));
if ({dispatch}) child.dispatchEvent(new MouseEvent('click', {{bubbles:true,cancelable:true}}));
else child.click();
return String(submits);
}})()"#
            ))
            .expect("a listener cannot add an activation target to the original event path");
        assert_eq!(result, "0", "dispatch={dispatch}");
    }
}

#[test]
fn button_step_commands_respect_live_number_input_constraints() {
    let mut vm = new_parsed_test_vm(
        "https://number-command.test/",
        r#"<!doctype html>
        <input id="amount" type="number" value="0" min="0" max="0.5" step="0.25">
        <button type="button" commandfor="amount"></button>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
        const input = document.querySelector('input');
        const button = document.querySelector('button');
        const commands = [], edits = [];
        input.addEventListener('command', e => {
            commands.push([e.command, e.source === button, e.cancelable]);
        });
        for (const name of ['beforeinput', 'input', 'change']) {
            input.addEventListener(name, () => edits.push(name));
        }
        const values = [];
        function step(command) {
            button.command = command;
            button.click();
            values.push(input.value);
        }
        step('StEp-Up');
        const reflected = button.command;
        input.addEventListener('command', e => e.preventDefault(), {once: true});
        step('STEP-DOWN');
        step('step-down');
        step('step-down');
        input.addEventListener('command', () => input.step = '0.5', {once: true});
        step('step-up');
        step('step-up');
        return JSON.stringify({reflected, values, edits, up: commands[0], down: commands[1]});
    })()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        r#"{"reflected":"step-up","values":["0.25","0.25","0","0","0.5","0.5"],"edits":[],"up":["step-up",true,true],"down":["step-down",true,true]}"#
    );
}

#[test]
fn button_step_commands_recheck_the_number_input_after_dispatch() {
    let mut vm = new_parsed_test_vm(
        "https://number-command-mutations.test/",
        r#"<!doctype html><fieldset><input id="n" type="number" value="1"></fieldset>
        <button type="button" command="step-up" commandfor="n"></button>"#,
    );
    let result = vm
        .eval(
            r#"(() => {
        const fieldset = document.querySelector('fieldset');
        const input = document.querySelector('input');
        const button = document.querySelector('button');
        let commands = 0;
        input.addEventListener('command', () => ++commands);
        for (const mutate of [
            () => input.readOnly = true,
            () => fieldset.disabled = true,
            () => input.step = 'any',
            () => input.type = 'range',
            () => input.remove(),
        ]) {
            input.addEventListener('command', mutate, {once: true});
            button.click();
            if (input.value !== '1') throw new Error('Unexpected step after ' + mutate);
            input.readOnly = false;
            input.step = '1';
            input.type = 'number';
            fieldset.disabled = false;
        }
        fieldset.append(input);
        input.type = 'text';
        button.click();
        return commands;
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "5");
}

#[test]
fn canceled_command_click_never_dispatches_a_command() {
    let mut vm = new_parsed_test_vm(
        "https://html.test/",
        r#"<!doctype html><body><button command="--save" commandfor="receiver"></button><section id="receiver"></section>"#,
    );
    let result = vm.eval(
        r#"
(() => {
  const button = document.querySelector('button');
  const target = document.querySelector('section');
  const events = [];
  target.addEventListener('command', e => events.push([e.command, e.source === button, e.cancelable].join(':')));
  button.addEventListener('click', e => e.preventDefault(), {once: true});
  button.click();
  if (events.length) return 'canceled click dispatched a command';
  button.click();
  return events.join(',');
})()
"#,
    ).unwrap();
    assert_eq!(result, "--save:true:true");
}

#[test]
fn nested_auto_popovers_remain_open_until_an_unrelated_popover_shows() {
    let mut vm = new_parsed_test_vm(
        "https://popover.test/",
        "<!doctype html><body><div popover><div popover></div></div><aside popover></aside>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const popovers = [...document.querySelectorAll('[popover]')];
  const state = () => popovers.map(el => el.matches(':popover-open')).join(',');
  popovers[0].showPopover();
  popovers[1].showPopover();
  const first = state();
  popovers[2].showPopover();
  return first + '|' + state();
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true,true,false|false,false,true");
}

#[test]
fn detaching_a_popover_in_beforetoggle_leaves_it_closed_on_reinsertion() {
    let mut vm = new_parsed_test_vm(
        "https://popover.test/",
        "<!doctype html><body><div popover></div>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const popover = document.querySelector('div');
  popover.showPopover();
  let closing = 0;
  popover.addEventListener('beforetoggle', e => {
    if (e.newState === 'closed') { closing++; popover.remove(); }
  }, {once: true});
  popover.hidePopover();
  document.body.append(popover);
  const closed = popover.matches(':popover-open');
  popover.showPopover();
  return [closing, closed, popover.matches(':popover-open')].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "1|false|true");
}

#[test]
fn range_step_base_uses_the_minimum_after_attribute_changes() {
    let mut vm = new_parsed_test_vm("https://forms.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const input = document.createElement('input');
  input.type = 'range';
  input.max = '9';
  input.min = '2';
  input.step = '2';
  input.value = '3';
  const log = [input.value];
  input.stepUp();
  log.push(input.value);
  input.min = '1';
  input.value = '5';
  log.push(input.value);
  input.stepDown();
  log.push(input.value);
  input.value = '99';
  log.push(input.value);
  return log.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "4|6|5|3|9");
}

#[test]
fn canceling_a_popover_button_command_keeps_the_invoked_target_closed() {
    let mut vm = new_parsed_test_vm(
        "https://forms.test/",
        r#"<!doctype html><body><button commandfor="pop" command="toggle-popover"></button><div id="pop" popover></div>"#,
    );
    let result = vm
        .eval(
            r#"
(() => {
  const button = document.querySelector('button');
  const popup = document.querySelector('[popover]');
  const log = [];
  popup.addEventListener('command', e => log.push(e.command));
  popup.addEventListener('command', e => e.preventDefault(), {once: true});
  button.click();
  log.push(popup.matches(':popover-open'));
  button.click();
  log.push(popup.matches(':popover-open'));
  popup.hidePopover();
  log.push(popup.matches(':popover-open'));
  return log.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "toggle-popover|false|toggle-popover|true|false");
}
