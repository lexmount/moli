use super::*;

#[test]
fn legacy_event_initializers_preserve_creation_state_and_convert_before_dispatch_guard() {
    let mut vm = new_parsed_test_vm(
        "https://legacy-event-init.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    let result = vm.eval(include_str!("legacy_event_init.js")).expect(
        "legacy event initializers should preserve native Event state and WebIDL conversion",
    );
    assert_eq!(result, "true");
}

#[test]
fn private_event_state_survives_shadowing_passive_dispatch_and_reuse() {
    let mut vm = new_parsed_test_vm(
        "https://event-state.test/",
        "<!doctype html><iframe></iframe>",
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
        const other = document.querySelector("iframe").contentWindow;
        const event = new other.CustomEvent("go", {cancelable: true, detail: 17});
        const {preventDefault} = Event.prototype;
        const {get} = Object.getOwnPropertyDescriptor(other.Event.prototype, "defaultPrevented");
        const target = new EventTarget();
        let calls = 0;
        Object.defineProperty(event, "defaultPrevented", {
          get() { ++calls; return false; }, set() { ++calls; }
        });
        Object.setPrototypeOf(event, Object.create(other.CustomEvent.prototype));
        const cancel = e => preventDefault.call(e);
        target.addEventListener("go", cancel, {passive: true, once: true});
        if (!target.dispatchEvent(event) || get.call(event)) return false;
        target.addEventListener("go", cancel, {once: true});
        if (target.dispatchEvent(event) || !get.call(event)) return false;
        cancel(event);
        return calls === 0 && !target.dispatchEvent(event) &&
               event.currentTarget === null && event.eventPhase === 0 && event.detail === 17;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn composition_reinitialization_converts_data_but_cannot_mutate_a_dispatching_event() {
    let mut vm = new_parsed_test_vm(
        "https://composition-dispatch-guard.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const event = new CompositionEvent('before', { data: 'old', bubbles: true });
  const target = new EventTarget();
  const log = [];
  target.addEventListener('before', () => {
    event.initCompositionEvent('after', false, false, null, {
      toString() { log.push('convert'); return 'new'; },
    });
    log.push(event.type, event.data, event.bubbles);
  });
  target.dispatchEvent(event);
  event.initCompositionEvent('after', false, false, null, 'new');
  log.push(event.type, event.data, event.bubbles);
  return log.join();
})()
"#,
        )
        .expect("check composition data conversion during active dispatch");
    assert_eq!(result, "convert,before,old,true,after,new,false");
}

#[test]
fn composition_event_converts_inherited_members_before_data() {
    let mut vm = new_parsed_test_vm(
        "https://composition-event-converts-inherited-members.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const log = [];
  const init = {
    get data() {
      log.push('data');
      return {toString() { log.push('string'); return '候補'; }};
    },
    get view() { log.push('view'); return window; },
    get detail() { log.push('detail'); return 2; },
    get bubbles() { log.push('bubbles'); return true; }
  };
  const e = new CompositionEvent('compositionupdate', init);
  return [...log, e.bubbles, e.detail, e.view === window, e.data].join('|');
})()
"#,
        )
        .expect("trace CompositionEvent dictionary conversion across inheritance");
    assert_eq!(result, "bubbles|detail|view|data|string|true|2|true|候補");
}

#[test]
fn legacy_mouse_initializer_converts_nullable_interfaces_and_short_before_mutation() {
    let mut vm = new_parsed_test_vm(
        "https://legacy-mouse-init.test/",
        "<!doctype html><iframe id=child></iframe>",
    );
    assert_eq!(
        vm.eval(
            r#"(() => {
                const target = document.implementation.createHTMLDocument('').createElement('select');
                Object.setPrototypeOf(target, null);
                const event = new MouseEvent('before');
                event.initMouseEvent('after', false, false, null, 0, 0, 0, 0, 0,
                    false, false, false, false, 0, target);
                return event.relatedTarget === target;
            })()"#,
        )
        .unwrap(),
        "true",
    );
    let result = vm
        .eval(include_str!("legacy_mouse_event_init.js"))
        .expect("legacy MouseEvent conversion matrix should execute");
    if result != "true" {
        let failures = vm
            .eval("JSON.stringify(__uiEventResults.rows.filter(row => !row.passed))")
            .expect("legacy MouseEvent failures should be available");
        panic!("legacy MouseEvent conversion failures: {failures}");
    }
}

#[test]
fn legacy_mouse_initializer_synchronizes_flags_and_resets_extended_modifiers() {
    let mut vm = new_parsed_test_vm(
        "https://legacy-mouse-modifiers.test/",
        "<!doctype html><html><head></head><body></body></html>",
    );
    assert_eq!(vm.eval(r#"
(() => {
  const frame = document.body.appendChild(document.createElement('iframe'));
  const extra = ['AltGraph', 'CapsLock', 'Fn', 'FnLock', 'Hyper', 'NumLock',
    'ScrollLock', 'Super', 'Symbol', 'SymbolLock'];
  for (const w of [window, frame.contentWindow]) {
    for (const C of [w.MouseEvent, w.WheelEvent, w.PointerEvent, w.DragEvent]) {
      const event = new C('before', {ctrlKey: true, modifierAltGraph: true, modifierCapsLock: true});
      if (!event.getModifierState('AltGraph') || !event.getModifierState('Control')) throw Error('initial modifier state');
      w.MouseEvent.prototype.initMouseEvent.call(event, 'after', true, false, w,
        0, 0, 0, 0, 0, false, true, true, false, 0, null);
      if (event.ctrlKey || !event.altKey || !event.shiftKey || event.metaKey) throw Error('legacy modifier flags');
      for (const key of ['Control', 'Alt', 'Shift', 'Meta', ...extra]) {
        if (event.getModifierState(key) !== (key === 'Alt' || key === 'Shift')) throw Error(C.name + ': stale ' + key);
      }
      w.MouseEvent.prototype.initMouseEvent.call(event, 'reset');
      for (const key of ['Control', 'Alt', 'Shift', 'Meta', ...extra]) {
        if (event.getModifierState(key)) throw Error('default reinitialization left ' + key);
      }
      const dispatch = new C('probe', {ctrlKey: true, modifierAltGraph: true});
      const target = w.document.createElement('div');
      let dispatchPreserved = false;
      target.addEventListener('probe', () => {
        w.MouseEvent.prototype.initMouseEvent.call(dispatch, 'ignored');
        dispatchPreserved = dispatch.type === 'probe' && dispatch.ctrlKey && dispatch.getModifierState('AltGraph');
      });
      target.dispatchEvent(dispatch);
      if (!dispatchPreserved) throw Error('reinitialized during dispatch');
    }
  }
  frame.remove();
  return 'ok';
})()
"#).expect("legacy MouseEvent modifier initialization probe"), "ok");
}
