use super::*;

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
