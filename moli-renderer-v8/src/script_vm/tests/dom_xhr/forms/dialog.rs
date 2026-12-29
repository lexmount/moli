use super::*;

#[cfg(feature = "devtools")]
fn activate_dialog_close_watcher_group(vm: &mut ScriptVm) {
    for event in ["keydown", "keyup"] {
        vm.dispatch_key_event(event, "a", "KeyA", "", 0, false, false)
            .unwrap();
    }
}

// Escape itself does not grant history activation.
#[cfg(feature = "devtools")]
fn press_dialog_escape(vm: &mut ScriptVm) {
    activate_dialog_close_watcher_group(vm);
    for event in ["keydown", "keyup"] {
        vm.dispatch_key_event(event, "Escape", "Escape", "", 0, false, false)
            .unwrap();
    }
}

#[test]
fn open_pseudo_tracks_details_and_dialog_without_requiring_modality() {
    let mut vm = new_parsed_test_vm(
        "https://open-state.test/",
        r#"<!doctype html>
        <style>
          section { color: black }
          section:has(> :open), :open + i { color: green }
          section > i { color: black }
        </style>
        <section><dialog></dialog><i></i><details></details><i></i></section>
        <div open></div><select open></select>"#,
    );
    let result = vm.eval(r#"
        (() => {
          const section = document.querySelector('section');
          const dialog = document.querySelector('dialog');
          const details = document.querySelector('details');
          const green = el => getComputedStyle(el).color === 'rgb(0, 128, 0)';
          const check = (open, modal = false) => {
            const matches = document.querySelectorAll(':open');
            if (matches.length !== (open ? 1 : 0) || (open && matches[0] !== open) ||
                dialog.matches(':modal') !== modal || green(section) !== !!open) return false;
            return [dialog, details].every(el =>
              el.matches(':open') === (el === open) && green(el.nextElementSibling) === (el === open));
          };
          if (!check(null)) return 'initial';
          dialog.show();
          if (!check(dialog)) return 'show';
          dialog.close();
          if (!check(null)) return 'close';
          dialog.showModal();
          if (!check(dialog, true)) return 'showModal';
          dialog.close();
          details.setAttribute('open', 'false');
          if (!check(details)) return 'details attribute';
          details.open = false;
          if (!check(null)) return 'details closed';
          const svg = document.createElementNS('http://www.w3.org/2000/svg', 'details');
          svg.setAttribute('open', '');
          details.setAttributeNS('urn:test', 'test:open', '');
          return !svg.matches(':open') && check(null) ? 'ok' : 'namespace';
        })()
    "#).expect("open state should be reflected in selector queries and related styles");
    assert_eq!(result, "ok");
}

#[test]
fn dialog_show_focuses_autofocus_descendant_only_once() {
    let mut vm = new_storage_test_vm("https://dialog-autofocus-once.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const host = document.body || root.appendChild(document.createElement('body'));
  const dialog = document.createElement('dialog');
  dialog.innerHTML = '<input><input id=target autofocus>';
  host.appendChild(dialog);
  dialog.show();
  const focusedOnShow = document.activeElement === dialog.querySelector('#target');
  document.activeElement.blur();
  return JSON.stringify({ focusedOnShow, activeAfterBlur: document.activeElement.localName });
})()
"#,
        )
        .expect("dialog autofocus-once probe should evaluate");

    assert_eq!(result, r#"{"focusedOnShow":true,"activeAfterBlur":"body"}"#);
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, runtime_ptr| {
        assert!(
            !crate::native_bridge::element::post_parse_autofocus_is_pending(
                unsafe { &*runtime_ptr },
                unsafe { &*runtime_ptr }.document_handle()
            )
        );
        assert!(
            !crate::native_bridge::element::process_post_parse_autofocus(
                scope,
                runtime_ptr,
                unsafe { &*runtime_ptr }.document_handle()
            )
        );
        Ok(())
    })
    .expect("processed dialog autofocus should suppress post-parse autofocus");
    assert_eq!(
        vm.eval("document.activeElement.localName")
            .expect("active element should remain readable"),
        "body"
    );
}

#[test]
fn dialog_show_without_focus_delegate_consumes_document_autofocus() {
    let mut vm = new_storage_test_vm("https://dialog-autofocus-consumed.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const host = document.body || root.appendChild(document.createElement('body'));
  const dialog = document.createElement('dialog');
  host.appendChild(dialog);
  dialog.show();
  const focusedDialog = document.activeElement === dialog;
  dialog.close();

  const input = document.createElement('input');
  input.id = 'later';
  input.autofocus = true;
  host.insertBefore(input, dialog);
  return JSON.stringify({ focusedDialog, focusedLater: document.activeElement === input });
})()
"#,
        )
        .expect("dialog autofocus-consumption probe should evaluate");

    assert_eq!(result, r#"{"focusedDialog":true,"focusedLater":false}"#);
    vm.with_default_context_scope_and_checkpoint_for_test(|scope, runtime_ptr| {
        assert!(
            !crate::native_bridge::element::post_parse_autofocus_is_pending(
                unsafe { &*runtime_ptr },
                unsafe { &*runtime_ptr }.document_handle()
            )
        );
        assert!(
            !crate::native_bridge::element::process_post_parse_autofocus(
                scope,
                runtime_ptr,
                unsafe { &*runtime_ptr }.document_handle()
            )
        );
        Ok(())
    })
    .expect("dialog focusing should consume later post-parse autofocus");
    assert_eq!(
        vm.eval("document.activeElement === document.querySelector('#later')")
            .expect("later autofocus state should remain readable"),
        "false"
    );
}

#[test]
fn dialog_show_skips_hidden_and_nonsequential_descendants() {
    let mut vm = new_storage_test_vm("https://dialog-focus-delegate.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const host = document.body || root.appendChild(document.createElement('body'));
  const dialog = document.createElement('dialog');
  dialog.innerHTML = `
    <dialog><button autofocus></button></dialog>
    <button hidden autofocus></button>
    <button tabindex=-1></button>
    <button id=target></button>`;
  host.appendChild(dialog);
  dialog.show();
  const focusedSequential = document.activeElement === dialog.querySelector('#target');
  dialog.querySelector('#target').remove();
  dialog.close();
  dialog.show();
  return JSON.stringify({
    focusedSequential,
    focusedDialogFallback: document.activeElement === dialog
  });
})()
"#,
        )
        .expect("dialog focus-delegate probe should evaluate");

    assert_eq!(
        result,
        r#"{"focusedSequential":true,"focusedDialogFallback":true}"#
    );
}

#[test]
fn inert_modal_dialog_clears_focus_outside_its_subtree() {
    let mut vm = new_storage_test_vm("https://inert-modal-focus-fixup.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const host = document.body || root.appendChild(document.createElement('body'));
  const outer = document.createElement('input');
  const dialog = document.createElement('dialog');
  dialog.inert = true;
  dialog.innerHTML = '<input autofocus>';
  host.append(outer, dialog);
  outer.focus();
  dialog.showModal();
  return JSON.stringify({
    focusedBody: document.activeElement === document.body,
    dialogOpen: dialog.open
  });
})()
"#,
        )
        .expect("inert modal focus-fixup probe should evaluate");

    assert_eq!(result, r#"{"focusedBody":true,"dialogOpen":true}"#);
}

#[tokio::test]
async fn closing_dialog_without_previous_focus_waits_for_rendering_to_blur() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    for show in ["showModal", "show"] {
        let mut vm = new_parsed_page_task_executor_test_vm(
            "https://dialog-close-without-previous-focus.test/",
            "<!doctype html><button>Outside</button><dialog><input></dialog>",
            &loader,
        );
        vm.eval(
            r#"
const dialog = document.querySelector('dialog');
const input = dialog.querySelector('input');
const outside = document.querySelector('button');
let blurs = 0;
input.addEventListener('blur', () => ++blurs);
"#,
        )
        .unwrap();
        assert_eq!(
            vm.eval("document.activeElement === document.body").unwrap(),
            "true"
        );
        vm.eval(&format!("dialog.{show}(); input.focus(); dialog.close()"))
            .unwrap();
        assert_eq!(
            vm.eval("[document.activeElement === input, blurs].join('|')")
                .unwrap(),
            "true|0",
            "{show} should keep focus during close"
        );
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        assert_eq!(
            vm.eval("[document.activeElement === document.body, blurs].join('|')")
                .unwrap(),
            "true|1",
            "{show} should blur once during rendering"
        );
        vm.eval("dialog.show(); outside.focus(); dialog.close()")
            .unwrap();
        vm.advance_timers_until_deadline_for_test(&loader)
            .await
            .unwrap();
        assert_eq!(
            vm.eval("document.activeElement === outside").unwrap(),
            "true"
        );
    }
}

#[test]
fn closing_dialog_restores_its_previously_focused_element() {
    let mut vm = new_storage_test_vm("https://dialog-focus-restoration.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const root = document.documentElement || document.appendChild(document.createElement('html'));
  const body = document.body || root.appendChild(document.createElement('body'));
  const before = document.createElement('button');
  const outside = document.createElement('button');
  const dialog = document.createElement('dialog');
  const shadowHost = document.createElement('div');
  const shadow = shadowHost.attachShadow({mode: 'open'});
  const shadowButton = document.createElement('button');
  shadow.appendChild(shadowButton);
  dialog.appendChild(shadowHost);
  body.append(before, outside, dialog);

  before.focus();
  dialog.show();
  shadowButton.focus();
  dialog.close();
  const shadowRestore = document.activeElement === before;

  before.focus();
  dialog.show();
  outside.focus();
  dialog.close();
  const outsidePreserved = document.activeElement === outside;

  const slotHost = document.createElement('div');
  const slotShadow = slotHost.attachShadow({mode: 'open'});
  slotShadow.innerHTML = '<dialog><slot></slot></dialog>';
  const slottedButton = document.createElement('button');
  slotHost.appendChild(slottedButton);
  body.appendChild(slotHost);
  const slotDialog = slotShadow.querySelector('dialog');
  before.focus();
  slotDialog.show();
  slottedButton.focus();
  slotDialog.close();
  const slottedRestore = document.activeElement === before;

  const modal = document.createElement('dialog');
  body.appendChild(modal);
  before.focus();
  modal.showModal();
  modal.blur();
  const blurredToBody = document.activeElement === body;
  modal.close();
  const modalRestore = document.activeElement === before;

  outside.focus();
  modal.show();
  const dialogFocused = document.activeElement === modal;
  modal.close();
  const dialogRestore = document.activeElement === outside;

  return [
    shadowRestore,
    outsidePreserved,
    slottedRestore,
    blurredToBody,
    modalRestore,
    dialogFocused,
    dialogRestore
  ].join('|');
})()
"#,
        )
        .expect("dialog focus restoration probe should evaluate");

    assert_eq!(result, "true|true|true|true|true|true|true");
}

#[tokio::test]
async fn dialog_toggle_events_cancel_opening_and_coalesce_state_changes() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://dialog-toggle-events.test/",
        &loader,
    );

    vm.eval("globalThis.__dialogTimerControl = setTimeout(() => {}, 0); true")
        .expect("callback timer control should evaluate");
    assert!(vm.has_ready_timeout());
    vm.eval("clearTimeout(__dialogTimerControl); requestAnimationFrame(() => {}); true")
        .expect("frame control should evaluate");
    assert!(vm.next_rendering_deadline().is_some());
    assert!(vm.next_timeout_deadline().is_none());

    let before_toggle = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const dialog = document.createElement('dialog');
  host.appendChild(dialog);
  globalThis.__dialogToggleEvents = [];
  globalThis.__dialogToggleTarget = dialog;

  dialog.addEventListener('beforetoggle', event => {
    __dialogToggleEvents.push(`cancel:${event.oldState}->${event.newState}:${dialog.open}:${event.cancelable}`);
    event.preventDefault();
  }, { once: true });
  dialog.show();
  const canceledOpen = dialog.open;

  dialog.addEventListener('beforetoggle', event => {
    __dialogToggleEvents.push(`before:${event.oldState}->${event.newState}:${dialog.open}:${event.cancelable}`);
  });
  dialog.addEventListener('toggle', event => {
    __dialogToggleEvents.push(`toggle:${event.oldState}->${event.newState}:${dialog.open}:${event.cancelable}`);
  });
  dialog.show();
  dialog.close();

  return JSON.stringify({
    canceledOpen,
    open: dialog.open,
    events: __dialogToggleEvents
  });
})()
"#,
        )
        .expect("dialog toggle setup should evaluate");

    assert_eq!(
        before_toggle,
        r#"{"canceledOpen":false,"open":false,"events":["cancel:closed->open:false:true","before:closed->open:false:true","before:open->closed:true:false"]}"#
    );

    assert!(
        vm.next_timeout_deadline().is_none(),
        "dialog toggle events must not create synthetic Page timers"
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .expect("coalesced dialog toggle event should run")
    );
    let after_toggle = vm
        .eval("JSON.stringify(__dialogToggleEvents)")
        .expect("coalesced dialog toggle state should evaluate");
    assert_eq!(
        after_toggle,
        r#"["cancel:closed->open:false:true","before:closed->open:false:true","before:open->closed:true:false","toggle:closed->closed:false:false"]"#
    );
}

#[tokio::test]
async fn dialog_commands_preserve_invoker_sources_through_close_requests() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://dialog-command-source.test/",
        &loader,
    );

    let opened = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const dialog = document.createElement('dialog');
  const opener = document.createElement('button');
  const closer = document.createElement('button');
  host.append(opener, dialog);
  dialog.appendChild(closer);
  opener.id = 'opener';
  opener.commandForElement = dialog;
  opener.command = 'show-modal';
  closer.id = 'closer';
  closer.commandForElement = dialog;
  closer.command = 'request-close';
  closer.value = 'initial';
  dialog.returnValue = 'seed';

  const events = [];
  for (const type of ['beforetoggle', 'toggle']) {
    dialog.addEventListener(type, event => {
      events.push([event.type, event.oldState, event.newState, event.source?.id]);
    });
  }
  dialog.addEventListener('cancel', () => events.push(['cancel']));
  dialog.addEventListener('close', () => events.push(['close', dialog.returnValue]));
  globalThis.dialogCommandProbe = {dialog, closer, events};
  opener.click();
  return dialog.open && dialog.matches(':modal');
})()
"#,
        )
        .expect("opening command should evaluate");
    assert_eq!(opened, "true");
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .expect("opening toggle should run")
    );

    let requested = vm
        .eval(
            r#"
(() => {
  const {dialog, closer} = dialogCommandProbe;
  dialog.addEventListener('cancel', event => event.preventDefault(), {once: true});
  closer.click();
  const canceled = [dialog.open, dialog.returnValue];
  dialog.addEventListener('command', () => {
    closer.command = 'close';
    closer.value = 'from-command';
  }, {once: true});
  dialog.addEventListener('cancel', () => closer.value = 'from-cancel', {once: true});
  closer.click();
  return JSON.stringify([canceled, dialog.open, dialog.returnValue]);
})()
"#,
        )
        .expect("request-close command should evaluate");
    assert_eq!(requested, r#"[[true,"seed"],false,"from-command"]"#);
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .expect("closing toggle should run")
    );
    assert!(
        vm.run_one_user_interaction_executor_turn(&loader)
            .await
            .expect("close event should run")
    );
    assert_eq!(
        vm.eval("JSON.stringify(dialogCommandProbe.events)")
            .expect("dialog command events should evaluate"),
        r#"[["beforetoggle","closed","open","opener"],["toggle","closed","open","opener"],["cancel"],["cancel"],["beforetoggle","open","closed","closer"],["toggle","open","closed","closer"],["close","from-command"]]"#
    );
}

#[test]
fn dialog_close_command_keeps_the_result_of_a_reentrant_close() {
    let mut vm = new_storage_test_vm("https://dialog-close-command-reentry.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const dialog = document.createElement('dialog');
  const button = document.createElement('button');
  host.appendChild(dialog);
  dialog.appendChild(button);
  button.commandForElement = dialog;
  button.command = 'close';
  button.value = 'outer';
  dialog.show();
  dialog.addEventListener('beforetoggle', () => dialog.close('inner'), {once: true});
  button.click();
  return JSON.stringify([dialog.open, dialog.returnValue]);
})()
"#,
        )
        .expect("reentrant close should evaluate");
    assert_eq!(result, r#"[false,"inner"]"#);
}

#[test]
fn dialog_submission_uses_the_html_submitter_value_and_preserves_a_missing_result() {
    let mut vm = new_storage_html_test_vm(
        "https://dialog-submission-uses-the-html-submitter-value-and-preserves-a-missing-result.test/",
    );
    let result = vm
        .eval(
            r#"
        (() => {
          return ["button", "input"].every(tag => {
            const dialog = document.createElement("dialog");
            dialog.innerHTML = '<form method="dialog"></form>';
            document.body.append(dialog);
            const submitter = document.createElement(tag);
            submitter.type = "submit";
            dialog.firstChild.append(submitter);
            submitter.setAttributeNS("urn:other", "value", "foreign");
            dialog.returnValue = "previous";
            dialog.show();
            submitter.click();
            if (dialog.open || dialog.returnValue !== "previous") return false;
            submitter.setAttributeNS(null, "value", "accepted");
            dialog.show();
            dialog.firstChild.requestSubmit(submitter);
            return !dialog.open && dialog.returnValue === "accepted";
          });
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "true");
}

#[test]
fn dialog_closed_by_fallback_tracks_modal_state_and_attribute_changes() {
    let mut vm = new_parsed_test_vm("https://closedby.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r###"
    (() => {

        const dialog = document.createElement('dialog');
        document.body.appendChild(dialog);
        dialog.setAttributeNS('urn:test', 'x:closedby', 'any');
        if (dialog.closedBy !== 'none') return 'closed';
        dialog.showModal();
        if (dialog.closedBy !== 'closerequest') return 'modal';
        dialog.setAttribute('closedby', 'AnY');
        if (dialog.closedBy !== 'any') return 'explicit';
        dialog.setAttribute('closedby', 'unknown');
        if (dialog.closedBy !== 'closerequest') return 'invalid';
        dialog.close();
        dialog.show();
        if (dialog.closedBy !== 'none') return 'non-modal';
        return 'ok';
    })()
    "###,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn dialog_show_methods_enforce_requested_state_and_active_document() {
    let mut vm = new_storage_test_vm("https://dialog-requested-state.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const outcome = callback => {
    try {
      callback();
      return "ok";
    } catch (error) {
      return `${error.name}:${error.code}:${error instanceof DOMException}`;
    }
  };

  const disconnected = document.createElement("dialog");
  const disconnectedModal = [outcome(() => disconnected.showModal()), disconnected.open];
  disconnected.show();
  const disconnectedNonModal = [
    outcome(() => disconnected.show()),
    outcome(() => disconnected.showModal()),
    disconnected.open
  ];
  disconnected.close();

  const connected = document.createElement("dialog");
  (document.body || document.documentElement || document).appendChild(connected);
  connected.show();
  const nonModal = [
    outcome(() => connected.show()),
    outcome(() => connected.showModal()),
    connected.open
  ];
  connected.close();

  connected.showModal();
  const modal = [
    outcome(() => connected.showModal()),
    outcome(() => connected.show()),
    connected.open
  ];
  connected.close();

  const inactiveDocument = document.implementation.createHTMLDocument("");
  const inactive = inactiveDocument.createElement("dialog");
  inactiveDocument.body.appendChild(inactive);
  const inactiveModal = [outcome(() => inactive.showModal()), inactive.open];

  return JSON.stringify({
    disconnectedModal,
    disconnectedNonModal,
    nonModal,
    modal,
    inactiveModal
  });
})()
"#,
        )
        .expect("dialog show state transitions should evaluate");

    assert_eq!(
        result,
        r#"{"disconnectedModal":["InvalidStateError:11:true",false],"disconnectedNonModal":["ok","InvalidStateError:11:true",true],"nonModal":["ok","InvalidStateError:11:true",true],"modal":["ok","InvalidStateError:11:true",true],"inactiveModal":["InvalidStateError:11:true",false]}"#
    );
}

#[tokio::test]
async fn dialog_form_submission_closes_with_submitter_result_and_queues_reentrant_close_events() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://dialog-form-submission.test/",
        &loader,
    );

    vm.eval("globalThis.__dialogTimerControl = setTimeout(() => {}, 0); true")
        .expect("callback timer control should evaluate");
    assert!(vm.has_ready_timeout());
    vm.eval("clearTimeout(__dialogTimerControl); requestAnimationFrame(() => {}); true")
        .expect("frame control should evaluate");
    assert!(vm.next_rendering_deadline().is_some());
    assert!(vm.next_timeout_deadline().is_none());

    let before_close_events = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const dialog = document.createElement('dialog');
  const form = document.createElement('form');
  form.method = 'dialog';
  const goodbye = document.createElement('input');
  goodbye.type = 'submit';
  goodbye.setAttribute('value', 'Goodbye');
  const hello = document.createElement('input');
  hello.type = 'submit';
  hello.setAttribute('value', 'Hello');
  form.append(goodbye, hello);
  dialog.appendChild(form);
  host.appendChild(dialog);

  globalThis.__dialogCloseEvents = [];
  dialog.returnValue = 'seed';
  dialog.close('ignored');
  const closedNoop = [dialog.returnValue, dialog.hasAttribute('returnvalue')];

  dialog.addEventListener('close', event => {
    __dialogCloseEvents.push([
      dialog.returnValue,
      event.isTrusted,
      event.bubbles,
      event.cancelable
    ]);
    if (__dialogCloseEvents.length === 1) {
      dialog.show();
      hello.click();
    }
  });

  dialog.show();
  goodbye.click();
  globalThis.__dialogProbe = {dialog, closedNoop};
  return JSON.stringify({
    closedNoop,
    open: dialog.open,
    returnValue: dialog.returnValue,
    contentAttribute: dialog.getAttribute('returnvalue'),
    events: __dialogCloseEvents
  });
})()
"#,
        )
        .expect("dialog form submission setup should evaluate");

    assert_eq!(
        before_close_events,
        r#"{"closedNoop":["seed",false],"open":false,"returnValue":"Goodbye","contentAttribute":null,"events":[]}"#
    );

    assert!(
        vm.next_timeout_deadline().is_none(),
        "dialog close must not create a synthetic Page timer"
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .expect("first coalesced dialog toggle event should run")
    );
    assert!(
        vm.run_one_user_interaction_executor_turn(&loader)
            .await
            .expect("first queued dialog close event should run")
    );
    let after_first_close_event = vm
        .eval(
            r#"JSON.stringify({
  open: __dialogProbe.dialog.open,
  returnValue: __dialogProbe.dialog.returnValue,
  events: __dialogCloseEvents
})"#,
        )
        .expect("first dialog close event state should evaluate");
    assert_eq!(
        after_first_close_event,
        r#"{"open":false,"returnValue":"Hello","events":[["Goodbye",true,false,false]]}"#
    );

    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .expect("second coalesced dialog toggle event should run")
    );
    assert!(
        vm.run_one_user_interaction_executor_turn(&loader)
            .await
            .expect("second queued dialog close event should run")
    );
    let after_second_close_event = vm
        .eval("JSON.stringify(__dialogCloseEvents)")
        .expect("second dialog close event state should evaluate");
    assert_eq!(
        after_second_close_event,
        r#"[["Goodbye",true,false,false],["Hello",true,false,false]]"#
    );
}

#[test]
fn dialog_form_submission_distinguishes_absent_and_empty_submitter_values() {
    let mut vm = new_storage_test_vm("https://dialog-valueless-submitter.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const dialog = document.createElement('dialog');
  const form = document.createElement('form');
  form.method = 'dialog';
  const submitter = document.createElement('button');
  submitter.type = 'submit';
  submitter.textContent = 'Close';
  form.appendChild(submitter);
  dialog.appendChild(form);
  host.appendChild(dialog);

  dialog.returnValue = 'previous';
  dialog.show();
  submitter.click();

  const absentValue = {
    open: dialog.open,
    returnValue: dialog.returnValue,
    valueAttribute: submitter.getAttribute('value')
  };

  dialog.returnValue = 'second';
  submitter.setAttribute('value', '');
  dialog.show();
  submitter.click();

  return JSON.stringify({
    absentValue,
    emptyValue: {
      open: dialog.open,
      returnValue: dialog.returnValue,
      valueAttribute: submitter.getAttribute('value')
    }
  });
})()
"#,
        )
        .expect("valueless dialog submitter probe should evaluate");

    assert_eq!(
        result,
        r#"{"absentValue":{"open":false,"returnValue":"previous","valueAttribute":null},"emptyValue":{"open":false,"returnValue":"","valueAttribute":""}}"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn modal_backdrop_clicks_target_the_dialog_and_respect_backdrop_style() {
    let mut vm = new_rendered_test_vm(
        "https://modal-backdrop.test/",
        r#"<!doctype html>
<style>
  dialog { visibility:hidden; pointer-events:none; }
  dialog::backdrop { visibility:visible; pointer-events:auto; }
  dialog.disabled::backdrop { pointer-events:none; }
  dialog.hidden::backdrop { visibility:hidden; }
  dialog.absent::backdrop { display:none; }
</style>
<body><dialog>Content</dialog>"#,
    );
    vm.eval(
        r#"
const dialog = document.querySelector('dialog');
const events = [];
document.body.addEventListener('pointerdown', e => events.push(e.target.localName));
dialog.addEventListener('click', () => events.push('click'));
dialog.showModal();
"#,
    )
    .unwrap();
    for class_name in ["", "disabled", "hidden", "absent"] {
        vm.eval(&format!(
            "dialog.className = '{class_name}'; events.length = 0"
        ))
        .unwrap();
        vm.publish_layout_for_test().unwrap();
        for event in ["mousedown", "mouseup"] {
            vm.dispatch_mouse_event_at_point(1.0, 1.0, event, 0, None, 0.0, 0.0)
                .unwrap();
        }
        let expected = if class_name.is_empty() {
            "dialog,click"
        } else {
            ""
        };
        assert_eq!(
            vm.eval("events.join(',')").unwrap(),
            expected,
            "{class_name}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_keydown_light_dismisses_modal_dialog() {
    let mut vm = new_storage_test_vm("https://dialog-escape-modal.test/");

    vm.eval(
        r#"
(() => {
  const d = document.createElement('dialog');
  d.id = 'modal';
  d.innerHTML = '<p>content</p>';
  (document.body || document.documentElement || document).appendChild(d);
  window.__events = [];
  d.addEventListener('cancel', () => { window.__events.push('cancel'); });
  d.addEventListener('close', () => { window.__events.push('close'); });
  document.addEventListener('keydown', e => { window.__key = e.key; });
  d.showModal();
  return d.open;
})()
"#,
    )
    .expect("modal dialog setup should evaluate");

    press_dialog_escape(&mut vm);

    let result = vm
        .eval(
            r#"
(() => JSON.stringify({
  open: document.getElementById('modal').open,
  key: window.__key,
  events: window.__events
}))()
"#,
        )
        .expect("modal Escape result should evaluate");
    let value: serde_json::Value = serde_json::from_str(&result).expect("json");
    assert_eq!(value["open"], serde_json::json!(false));
    assert_eq!(value["key"], serde_json::json!("Escape"));
    assert!(
        value["events"]
            .as_array()
            .expect("events array")
            .contains(&serde_json::json!("cancel")),
        "cancel must fire before Escape closes a modal dialog; got {result}"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_keydown_respects_prevent_default() {
    let mut vm = new_storage_test_vm("https://dialog-escape-prevent-default.test/");
    vm.eval("const root = document.documentElement || document.appendChild(document.createElement('html')); if (!document.body) root.appendChild(document.createElement('body'))")
        .unwrap();

    vm.eval(
        r#"
(() => {
  const host = document.body || document.documentElement || document;
  window.__cancels = [];
  document.addEventListener('keydown', e => {
    window.__key = e.key;
    if (window.__blockEscape) { e.preventDefault(); }
  });
  function make(id, preventCancel) {
    const d = document.createElement('dialog');
    d.id = id;
    host.appendChild(d);
    if (preventCancel) {
      d.addEventListener('cancel', e => { window.__cancels.push(id); e.preventDefault(); });
    } else {
      d.addEventListener('cancel', () => { window.__cancels.push(id); });
    }
    d.showModal();
    return d;
  }
  window.__make = make;
})()
"#,
    )
    .expect("prevent-default dialog setup should evaluate");

    // A keydown preventDefault suppresses the whole light-dismiss.
    vm.eval("window.__blockEscape = true; window.__make('kd', false);")
        .expect("blocked dialog");
    press_dialog_escape(&mut vm);
    let blocked = vm
        .eval(
            r#"(JSON.stringify({ open: document.getElementById('kd').open, cancels: window.__cancels }))"#,
        )
        .expect("blocked result should evaluate");
    assert_eq!(
        blocked, r#"{"open":true,"cancels":[]}"#,
        "preventing the keydown must suppress the dialog light-dismiss"
    );

    // A cancel preventDefault fires cancel but keeps the dialog open.
    vm.eval("window.__blockEscape = false; window.__make('cc', true);")
        .expect("cancel-catch dialog");
    press_dialog_escape(&mut vm);
    let cancel_caught = vm
        .eval(
            r#"(JSON.stringify({ open: document.getElementById('cc').open, cancels: window.__cancels }))"#,
        )
        .expect("cancel-caught result should evaluate");
    assert_eq!(
        cancel_caught, r#"{"open":true,"cancels":["cc"]}"#,
        "a prevented cancel must keep the dialog open"
    );
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_respects_modeless_dialog_close_policy() {
    for (open_dialog, policy, should_close) in [
        ("d.show()", "", false),
        ("d.show()", "none", false),
        ("d.show()", "closerequest", true),
        ("d.show()", "any", true),
        ("d.open = true", "", false),
        ("d.open = true", "closerequest", true),
    ] {
        let mut vm = new_storage_test_vm("https://dialog-escape-non-modal.test/");
        vm.eval(&format!(
            r#"
(() => {{
  const d = document.createElement('dialog');
  d.id = 'plain';
  (document.body || document.documentElement || document).appendChild(d);
  if ('{policy}') d.closedBy = '{policy}';
  window.__cancels = 0;
  d.addEventListener('cancel', () => window.__cancels += 1);
  {open_dialog};
}})()
"#
        ))
        .unwrap();
        press_dialog_escape(&mut vm);
        assert_eq!(
            vm.eval("JSON.stringify([document.getElementById('plain').open, __cancels])")
                .unwrap(),
            format!("[{},{}]", !should_close, u8::from(should_close)),
            "{open_dialog}; closedby={policy}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_follows_modal_open_order() {
    for (options, expected) in [
        (
            r#"{}"#,
            r#"{"open":[false,false],"cancels":["second","first"]}"#,
        ),
        (
            r#"{"openOrder":["second","first"]}"#,
            r#"{"open":[false,false],"cancels":["first","second"]}"#,
        ),
        (
            r#"{"creationOrder":["second","first"]}"#,
            r#"{"open":[false,false],"cancels":["second","first"]}"#,
        ),
        (
            r#"{"creationOrder":["second","first"],"openOrder":["second","first"]}"#,
            r#"{"open":[false,false],"cancels":["first","second"]}"#,
        ),
        (
            r#"{"reopen":"first"}"#,
            r#"{"open":[false,false],"cancels":["first","second"]}"#,
        ),
        (
            r#"{"creationOrder":["second","first"],"openOrder":["second","first"],"reopen":"second"}"#,
            r#"{"open":[false,false],"cancels":["second","first"]}"#,
        ),
        (
            r#"{"repeat":"first"}"#,
            r#"{"open":[false,false],"cancels":["second","first"]}"#,
        ),
        (
            r#"{"openOrder":["second","first"],"repeat":"second"}"#,
            r#"{"open":[false,false],"cancels":["first","second"]}"#,
        ),
    ] {
        let mut vm = new_storage_test_vm("https://dialog-modal-order.test/");
        vm.eval(&format!(
            "globalThis.dialogProbe = ({})({options})",
            include_str!("dialog_escape_order.js")
        ))
        .unwrap();
        press_dialog_escape(&mut vm);
        assert_eq!(
            vm.eval("JSON.stringify(dialogProbe.state())").unwrap(),
            expected,
            "options {options}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_cancellation_preserves_modal_order() {
    let mut vm = new_storage_test_vm("https://dialog-cancel-modal-order.test/");
    vm.eval(&format!(
        "globalThis.dialogProbe = ({})({{openOrder:['second'], blockKeydown:true}})",
        include_str!("dialog_escape_order.js")
    ))
    .unwrap();
    activate_dialog_close_watcher_group(&mut vm);
    vm.eval("dialogProbe.dialogs.first.showModal()").unwrap();
    for (prepare, expected) in [
        ("", r#"{"open":[true,true],"cancels":[]}"#),
        (
            "dialogProbe.blockKeydown=false;dialogProbe.blockCancel=true",
            r#"{"open":[true,true],"cancels":["first"]}"#,
        ),
        (
            "dialogProbe.blockCancel=false",
            r#"{"open":[false,true],"cancels":["first","first"]}"#,
        ),
        (
            "",
            r#"{"open":[false,false],"cancels":["first","first","second"]}"#,
        ),
    ] {
        vm.eval(prepare).unwrap();
        press_dialog_escape(&mut vm);
        assert_eq!(
            vm.eval("JSON.stringify(dialogProbe.state())").unwrap(),
            expected
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_is_scoped_to_keyboard_dispatch_document() {
    for owner in 0..2 {
        let mut vm = new_storage_test_vm("https://dialog-escape-documents.test/");
        vm.eval(
            r#"
const root = document.documentElement || document.appendChild(document.createElement('html'));
if (!document.body) root.appendChild(document.createElement('body'));
document.body.innerHTML = '<dialog id=parent><button type=button>Continue</button><iframe id=child></iframe></dialog>';
const realms = [window, document.getElementById('child').contentWindow];
globalThis.dialogs = [];
globalThis.cancels = [];
for (let i = 0; i < realms.length; i++) {
  const dialog = i === 0 ? document.getElementById('parent')
    : realms[i].document.createElement('dialog');
  if (i !== 0) {
    dialog.innerHTML = '<button type=button>Continue</button>';
    realms[i].document.body.appendChild(dialog);
  }
  dialog.addEventListener('cancel', () => cancels.push(i));
  dialog.showModal();
  dialogs.push(dialog);
}
"#,
        )
        .unwrap();
        vm.eval(&format!("dialogs[{owner}].querySelector('button').focus()"))
            .unwrap();
        press_dialog_escape(&mut vm);
        assert_eq!(
            vm.eval("JSON.stringify([dialogs.map(dialog => dialog.open), cancels])")
                .unwrap(),
            if owner == 0 {
                "[[false,true],[0]]"
            } else {
                "[[true,false],[1]]"
            }
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_untrusted_keydown_keeps_modal_order() {
    let mut vm = new_storage_test_vm("https://dialog-untrusted-escape.test/");
    vm.eval(&format!(
        "globalThis.dialogProbe = ({})({{openOrder:['second','first']}})",
        include_str!("dialog_escape_order.js")
    ))
    .unwrap();
    assert_eq!(
        vm.eval(
            "dialogProbe.dialogs.first.dispatchEvent(new KeyboardEvent('keydown', {key:'Escape', code:'Escape', bubbles:true, cancelable:true})); JSON.stringify(dialogProbe.state())"
        )
        .unwrap(),
        r#"{"open":[true,true],"cancels":[]}"#
    );
    press_dialog_escape(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(dialogProbe.state())").unwrap(),
        r#"{"open":[false,false],"cancels":["first","second"]}"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_uses_internal_keyboard_key() {
    for replace_prototype in [false, true] {
        for (key, code, spoof, expected_open, expected_cancels) in [
            ("a", "KeyA", "Escape", true, 0),
            ("Escape", "Escape", "x", false, 1),
        ] {
            let mut vm = new_storage_test_vm("https://dialog-escape-internal-key.test/");
            vm.eval(&format!(
                r#"
globalThis.dialogProbe = ({fixture})({{openOrder:['first']}});
globalThis.keyReads = 0;
document.addEventListener('keydown', event => {{
  const target = {replace_prototype} ? KeyboardEvent.prototype : event;
  Object.defineProperty(target, 'key', {{configurable:true, get() {{
    keyReads++;
    return '{spoof}';
  }}}});
}});
"#,
                fixture = include_str!("dialog_escape_order.js"),
            ))
            .unwrap();
            vm.dispatch_key_event("keydown", key, code, "", 0, false, false)
                .unwrap();
            assert_eq!(
                vm.eval("JSON.stringify([dialogProbe.dialogs.first.open, dialogProbe.state().cancels.length, keyReads])")
                    .unwrap(),
                format!("[{expected_open},{expected_cancels},0]"),
                "key {key}, public key {spoof}, prototype override {replace_prototype}"
            );
        }
    }
}

#[cfg(feature = "devtools")]
#[tokio::test]
async fn dialog_escape_cancel_reentry_is_bound_to_original_opening() {
    for (action, expected, queues_close) in [
        ("dialog.close(); dialog.showModal()", "[true,false]", true),
        ("dialog.close(); dialog.show()", "[true,false]", true),
        ("dialog.close()", "[false,false]", true),
        (
            "dialogProbe.dialogs.second.showModal()",
            "[false,true]",
            true,
        ),
        ("dialog.showModal()", "[false,false]", true),
        (
            "dialog.removeAttribute('open'); dialog.setAttribute('open', '')",
            "[true,false]",
            false,
        ),
        (
            "dialog.setAttribute('open', 'still-open')",
            "[false,false]",
            true,
        ),
        (
            "dialog.setAttributeNS('urn:probe', 'x:open', ''); dialog.removeAttributeNS('urn:probe', 'open')",
            "[false,false]",
            true,
        ),
    ] {
        let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://dialog-escape-reentrant-cancel.test/",
            &loader,
        );
        vm.eval(&format!(
            r#"
globalThis.dialogProbe = ({fixture})({{openOrder:['first']}});
dialogProbe.dialogs.first.addEventListener('cancel', () => {{
  const dialog = dialogProbe.dialogs.first;
  {action};
}}, {{once:true}});
"#,
            fixture = include_str!("dialog_escape_order.js"),
        ))
        .unwrap();
        press_dialog_escape(&mut vm);
        assert_eq!(
            vm.eval(
                "JSON.stringify([dialogProbe.dialogs.first.open, dialogProbe.dialogs.second.open])"
            )
            .unwrap(),
            expected,
            "cancel action: {action}"
        );
        assert_eq!(
            vm.run_one_user_interaction_executor_turn(&loader)
                .await
                .unwrap(),
            queues_close,
            "cancel action: {action}"
        );
        assert_eq!(
            vm.eval("JSON.stringify(dialogProbe.events.map(event => event.type))")
                .unwrap(),
            if queues_close {
                r#"["cancel","close"]"#
            } else {
                r#"["cancel"]"#
            },
            "cancel action: {action}"
        );
        assert!(
            !vm.run_one_user_interaction_executor_turn(&loader)
                .await
                .unwrap(),
            "cancel action must not queue a second close: {action}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_after_adoption_uses_destination_registration() {
    for explicit_removal in [false, true] {
        let mut vm = new_storage_test_vm("https://dialog-escape-adoption.test/");
        vm.eval(&format!(
            r#"
globalThis.dialogProbe = ({fixture})({{openOrder:['first']}});
const frame = document.body.appendChild(document.createElement('iframe'));
const dialog = dialogProbe.dialogs.first;
if ({explicit_removal}) dialog.remove();
frame.contentDocument.body.appendChild(dialog);
dialog.removeAttribute('open');
dialog.showModal();
dialog.querySelector('button').focus();
"#,
            fixture = include_str!("dialog_escape_order.js"),
        ))
        .unwrap();
        press_dialog_escape(&mut vm);
        assert_eq!(
            vm.eval("JSON.stringify(dialogProbe.state())").unwrap(),
            r#"{"open":[false,false],"cancels":["first"]}"#
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_after_atomic_move_keeps_original_opening_order() {
    let mut vm = new_storage_test_vm("https://dialog-escape-atomic-move.test/");
    vm.eval(&format!(
        r#"
globalThis.dialogProbe = ({fixture})({{openOrder:['first']}});
"#,
        fixture = include_str!("dialog_escape_order.js"),
    ))
    .unwrap();
    activate_dialog_close_watcher_group(&mut vm);
    vm.eval(
        "dialogProbe.dialogs.second.showModal(); document.body.appendChild(document.createElement('div')).moveBefore(dialogProbe.dialogs.first, null); dialogProbe.dialogs.second.querySelector('button').focus()",
    )
    .unwrap();
    press_dialog_escape(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(dialogProbe.state())").unwrap(),
        r#"{"open":[true,false],"cancels":["second"]}"#
    );
    vm.eval("dialogProbe.dialogs.first.querySelector('button').focus()")
        .unwrap();
    press_dialog_escape(&mut vm);
    assert_eq!(
        vm.eval("JSON.stringify(dialogProbe.state())").unwrap(),
        r#"{"open":[false,false],"cancels":["second","first"]}"#
    );
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_respects_closedby_policy() {
    for (attribute, expected_open) in [
        (None, false),
        (Some("none"), true),
        (Some("NONE"), true),
        (Some(" none "), false),
        (Some("closerequest"), false),
        (Some("any"), false),
        (Some("invalid"), false),
    ] {
        let mut vm = new_storage_test_vm("https://dialog-escape-closedby.test/");
        vm.eval(&format!(
            r#"
globalThis.dialogProbe = ({fixture})({{openOrder:['first']}});
const closedby = {attribute};
if (closedby !== null) dialogProbe.dialogs.first.setAttribute('closedby', closedby);
"#,
            fixture = include_str!("dialog_escape_order.js"),
            attribute = serde_json::to_string(&attribute).unwrap(),
        ))
        .unwrap();
        press_dialog_escape(&mut vm);
        assert_eq!(
            vm.eval("JSON.stringify([dialogProbe.dialogs.first.open, dialogProbe.state().cancels.length])").unwrap(),
            format!("[{expected_open},{}]", u8::from(!expected_open)),
            "closedby={attribute:?}"
        );
        // A policy that disables user closure does not disable script closure.
        vm.eval("dialogProbe.dialogs.first.close()").unwrap();
        assert_eq!(vm.eval("dialogProbe.dialogs.first.open").unwrap(), "false");
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_rechecks_closedby_after_keyboard_and_cancel_listeners() {
    for (event, initial, action, expected_open, expected_cancels) in [
        (
            "keydown",
            "closerequest",
            "setAttribute('closedby', 'none')",
            true,
            0,
        ),
        ("keydown", "none", "removeAttribute('closedby')", false, 1),
        (
            "cancel",
            "closerequest",
            "setAttribute('closedby', 'none')",
            true,
            1,
        ),
    ] {
        let mut vm = new_storage_test_vm("https://dialog-escape-dynamic-closedby.test/");
        vm.eval(&format!(
            r#"
globalThis.dialogProbe = ({fixture})({{openOrder:['first']}});
const dialog = dialogProbe.dialogs.first;
dialog.setAttribute('closedby', '{initial}');
const target = '{event}' === 'keydown' ? document : dialog;
target.addEventListener('{event}', () => dialog.{action});
"#,
            fixture = include_str!("dialog_escape_order.js"),
        ))
        .unwrap();
        press_dialog_escape(&mut vm);
        assert_eq!(
            vm.eval("JSON.stringify([dialogProbe.dialogs.first.open, dialogProbe.state().cancels.length])").unwrap(),
            format!("[{expected_open},{expected_cancels}]"),
            "{event}: {action}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_closedby_ignores_namespaced_attributes() {
    for (on_cancel, policy, expected_open) in [
        (
            false,
            "dialog.setAttributeNS('urn:probe', 'closedby', 'none');",
            false,
        ),
        (
            false,
            "dialog.setAttributeNS('urn:probe', 'closedby', 'any');
             dialog.setAttributeNS(null, 'closedby', 'none');",
            true,
        ),
        (
            false,
            "dialog.setAttributeNS(null, 'closedby', 'none');
             dialog.setAttributeNS('urn:probe', 'closedby', 'any');",
            true,
        ),
        (
            true,
            "dialog.setAttributeNS('urn:probe', 'closedby', 'none');",
            false,
        ),
        (
            true,
            "dialog.setAttributeNS('urn:probe', 'closedby', 'any');
             dialog.setAttributeNS(null, 'closedby', 'none');",
            true,
        ),
    ] {
        let mut vm = new_storage_test_vm("https://dialog-escape-closedby-namespace.test/");
        vm.eval(&format!(
            r#"
globalThis.dialogProbe = ({fixture})({{openOrder:['first']}});
const dialog = dialogProbe.dialogs.first;
const setPolicy = () => {{ {policy} }};
if ({on_cancel}) dialog.addEventListener('cancel', setPolicy);
else setPolicy();
"#,
            fixture = include_str!("dialog_escape_order.js"),
        ))
        .unwrap();
        press_dialog_escape(&mut vm);
        let expected_cancels = u8::from(on_cancel || !expected_open);
        assert_eq!(
            vm.eval("JSON.stringify([dialogProbe.dialogs.first.open, dialogProbe.state().cancels.length])").unwrap(),
            format!("[{expected_open},{expected_cancels}]"),
            "on_cancel={on_cancel}: {policy}"
        );
    }
}

#[cfg(feature = "devtools")]
#[test]
fn dialog_escape_skips_disabled_watchers_within_the_last_group() {
    for (split_group, expected) in [
        (false, r#"{"open":[false,true],"cancels":["first"]}"#),
        (true, r#"{"open":[true,true],"cancels":[]}"#),
    ] {
        let mut vm = new_storage_test_vm("https://dialog-escape-disabled-top.test/");
        vm.eval(&format!(
            "globalThis.dialogProbe = ({})({{openOrder:['first']}})",
            include_str!("dialog_escape_order.js"),
        ))
        .unwrap();
        if split_group {
            activate_dialog_close_watcher_group(&mut vm);
        }
        vm.eval(
            "dialogProbe.dialogs.second.closedBy = 'none'; dialogProbe.dialogs.second.showModal()",
        )
        .unwrap();
        press_dialog_escape(&mut vm);
        assert_eq!(
            vm.eval("JSON.stringify(dialogProbe.state())").unwrap(),
            expected,
            "separate groups: {split_group}"
        );
    }
}

#[test]
fn dialog_details_open_reflection() {
    let mut vm = new_storage_test_vm("https://reflected-dialog-details-open-reflection.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const namespace = 'urn:custom';
  for (const [tag, attribute, property, foreignValue, nativeValue, initial, expected] of [["dialog", "open", "open", "", "", false, true], ["details", "open", "open", "", "", false, true]]) {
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
fn dialog_closed_by_reflects_the_computed_state_and_keeps_raw_attribute_values() {
    let mut vm = new_storage_html_test_vm("https://dialog-closed-by.test/");
    let result = vm
        .eval(
            r#"
        (() => {
          const dialog = document.body.appendChild(document.createElement("dialog"));
          const states = [dialog.closedBy];
          dialog.closedBy = "ANY";
          states.push(dialog.getAttribute("closedby"), dialog.closedBy);
          dialog.closedBy = "unsupported";
          states.push(dialog.closedBy);
          dialog.showModal();
          states.push(dialog.closedBy);
          dialog.setAttribute("closedby", "NONE");
          states.push(dialog.closedBy);
          dialog.removeAttribute("closedby");
          states.push(dialog.closedBy);
          dialog.close();
          states.push(dialog.closedBy);
          return states.join("|");
        })()
    "#,
        )
        .expect("closedBy reflects the computed dialog closing state");
    assert_eq!(
        result,
        "none|ANY|any|none|closerequest|none|closerequest|none"
    );
}

#[test]
fn dialog_open_reflection_preserves_modality_until_close_or_removal() {
    let mut vm = new_parsed_test_vm(
        "https://dialog-open-reflection.test/",
        "<!doctype html><button>Outside</button><dialog><input autofocus></dialog>",
    );

    let result = vm
        .eval(
            r#"
(() => {
  const dialog = document.querySelector('dialog');
  const outside = document.querySelector('button');
  const isModal = () => {
    outside.focus();
    return dialog.matches(':modal') && dialog.closedBy === 'closerequest' &&
      document.activeElement !== outside;
  };
  const isModeless = () => {
    outside.focus();
    return !dialog.matches(':modal') && dialog.closedBy === 'none' &&
      document.activeElement === outside;
  };

  dialog.showModal();
  dialog.open = true;
  if (!isModal()) return 'repeated write';
  dialog.open = false;
  if (dialog.open || !isModal()) return 'hidden';
  dialog.close();
  if (!isModal()) return 'close without open';
  dialog.open = true;
  if (!isModal()) return 'restored';
  dialog.close();
  if (dialog.open || !isModeless()) return 'closed';

  dialog.showModal();
  dialog.removeAttribute('open');
  dialog.show();
  if (!dialog.open || !isModal()) return 'shown again';
  dialog.remove();
  document.body.append(dialog);
  if (!dialog.open || !isModeless()) return 'reconnected';
  return 'ok';
})()
"#,
        )
        .expect("dialog state should be observable after changing open");
    assert_eq!(result, "ok");
}

#[test]
fn dialog_close_has_no_required_arguments_and_accepts_an_optional_return_value() {
    let mut vm = new_parsed_test_vm(
        "https://dialog-close-arguments.test/",
        "<!doctype html><body><dialog></dialog>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const dialog = document.querySelector('dialog');
  const values = [dialog.close.length];
  for (const args of [[], [undefined], [null], [''], ['result']]) {
    dialog.returnValue = 'initial';
    dialog.show();
    dialog.close(...args);
    if (dialog.open) throw new Error('close left the dialog open');
    values.push(dialog.returnValue);
  }
  return JSON.stringify(values);
})()
"#,
        )
        .expect("close a dialog with omitted and explicit return values");
    assert_eq!(result, r#"[0,"initial","initial","null","","result"]"#);
}

#[tokio::test]
async fn dialog_request_close_ignores_recursive_cancel_and_queues_close() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://dialog-request-close-recursive.test/",
        &loader,
    );

    let before_close = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const dialog = document.createElement('dialog');
  host.appendChild(dialog);
  globalThis.__dialogRequestCloseEvents = [];
  let cancelCount = 0;
  dialog.addEventListener('cancel', event => {
    cancelCount += 1;
    __dialogRequestCloseEvents.push(`${event.type}:${event.bubbles}:${event.cancelable}`);
    dialog.requestClose('nested');
  });
  dialog.addEventListener('close', event => {
    __dialogRequestCloseEvents.push(`${event.type}:${event.bubbles}:${event.cancelable}`);
  });

  dialog.showModal();
  dialog.requestClose('outer');
  return JSON.stringify({
    length: dialog.requestClose.length,
    cancelCount,
    open: dialog.open,
    returnValue: dialog.returnValue,
    events: __dialogRequestCloseEvents
  });
})()
"#,
        )
        .expect("recursive dialog requestClose setup should evaluate");

    assert_eq!(
        before_close,
        r#"{"length":0,"cancelCount":1,"open":false,"returnValue":"outer","events":["cancel:false:true"]}"#
    );

    assert!(
        vm.next_timeout_deadline().is_none(),
        "dialog requestClose must not create synthetic Page timers"
    );
    assert!(
        vm.run_one_dom_manipulation_task_executor_turn(
            PageDomManipulationTestFamily::ElementToggle,
            &loader,
        )
        .await
        .expect("coalesced dialog toggle event should run")
    );
    assert!(
        vm.run_one_user_interaction_executor_turn(&loader)
            .await
            .expect("queued dialog close event should run")
    );
    let after_close = vm
        .eval("JSON.stringify(__dialogRequestCloseEvents)")
        .expect("dialog requestClose event log should evaluate");
    assert_eq!(after_close, r#"["cancel:false:true","close:false:false"]"#);
}

#[test]
fn dialog_request_close_honors_cancellation_and_active_document() {
    let mut vm = new_storage_test_vm("https://dialog-request-close-state.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const host = document.body || document.documentElement || document;
  const dialog = document.createElement('dialog');
  host.appendChild(dialog);
  dialog.returnValue = 'seed';
  dialog.show();
  dialog.addEventListener('cancel', event => event.preventDefault(), { once: true });
  dialog.requestClose('blocked');
  const canceled = [dialog.open, dialog.returnValue];
  dialog.requestClose('accepted');
  const accepted = [dialog.open, dialog.returnValue];

  const disconnected = document.createElement('dialog');
  disconnected.open = true;
  disconnected.requestClose('disconnected');

  const inactiveDocument = document.implementation.createHTMLDocument('');
  const inactive = inactiveDocument.createElement('dialog');
  inactiveDocument.body.appendChild(inactive);
  inactive.open = true;
  inactive.requestClose('inactive');

  return JSON.stringify({
    canceled,
    accepted,
    disconnected: [disconnected.open, disconnected.returnValue],
    inactive: [inactive.open, inactive.returnValue]
  });
})()
"#,
        )
        .expect("dialog requestClose state probe should evaluate");

    assert_eq!(
        result,
        r#"{"canceled":[true,"seed"],"accepted":[false,"accepted"],"disconnected":[true,""],"inactive":[true,""]}"#
    );
}

#[test]
fn dialog_close_methods_have_no_required_arguments_and_accept_an_optional_return_value() {
    let mut vm = new_parsed_test_vm(
        "https://dialog-close-arguments.test/",
        "<!doctype html><body><dialog></dialog>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const dialog = document.querySelector('dialog');
  return JSON.stringify(['close', 'requestClose'].map(method => {
    const values = [dialog[method].length];
    for (const args of [[], [undefined], [null], [''], ['result']]) {
      dialog.returnValue = 'initial';
      dialog.show();
      dialog[method](...args);
      if (dialog.open) throw new Error(method + ' left the dialog open');
      values.push(dialog.returnValue);
    }
    return values;
  }));
})()
"#,
        )
        .expect("close a dialog with omitted and explicit return values");
    assert_eq!(
        result,
        r#"[[0,"initial","initial","null","","result"],[0,"initial","initial","null","","result"]]"#
    );
}

#[test]
fn dialog_request_close_preserves_state_until_cancel_is_accepted() {
    let mut vm = new_parsed_test_vm(
        "https://dialog.test/",
        "<!doctype html><body><dialog></dialog>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const dialog = document.querySelector('dialog');
  dialog.returnValue = 'saved';
  const open = [];
  dialog.addEventListener('cancel', event => {
    open.push(dialog.open);
    if (open.length === 1) event.preventDefault();
  });
  dialog.showModal();
  dialog.requestClose('ignored');
  const log = [dialog.open, dialog.returnValue];
  dialog.requestClose('final');
  return log.concat(dialog.open, dialog.returnValue, [open]).join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|saved|false|final|true,true");
}
