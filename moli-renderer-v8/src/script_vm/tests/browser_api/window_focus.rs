use super::*;

#[test]
fn window_focus_history_keeps_unfocused_windows_and_shared_ancestor_times() {
    let mut vm = new_storage_test_vm("https://focus-history.test/");
    vm.eval(r#"
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        body.innerHTML = '<iframe id=a></iframe><iframe id=b></iframe>';
        document.getElementById('a').focus();
    "#).unwrap();
    let (a, b) = {
        let host = vm._context_host.borrow();
        let frames = host.child_browsing_context_handles_in_document_order();
        (frames[0], frames[1])
    };
    let first = {
        let host = vm._context_host.borrow();
        let order = host
            .window_last_focus_order(crate::native_bridge::OwnerDispatchScope::Child(a))
            .unwrap();
        assert_eq!(
            host.window_last_focus_order(crate::native_bridge::OwnerDispatchScope::Top),
            Some(order)
        );
        assert_eq!(
            host.window_last_focus_order(crate::native_bridge::OwnerDispatchScope::Child(b)),
            None
        );
        order
    };
    vm.eval("document.getElementById('b').focus()").unwrap();
    let host = vm._context_host.borrow();
    let second = host
        .window_last_focus_order(crate::native_bridge::OwnerDispatchScope::Child(b))
        .unwrap();
    assert!(second > first);
    assert_eq!(
        host.window_last_focus_order(crate::native_bridge::OwnerDispatchScope::Top),
        Some(second)
    );
    assert_eq!(
        host.window_last_focus_order(crate::native_bridge::OwnerDispatchScope::Child(a)),
        Some(first)
    );
}

#[test]
fn document_has_focus_checks_every_live_ancestor_in_the_native_focus_chain() {
    let mut vm = new_storage_test_vm("https://document-focus-chain.test/");
    let result = vm.eval(r#"(() => {
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        body.innerHTML = '<input id=top><iframe id=outer></iframe>';
        const outer = document.getElementById('outer');
        const middle = outer.contentDocument;
        middle.body.innerHTML = '<input id=middle><iframe id=inner></iframe>';
        const inner = middle.getElementById('inner');
        const deep = inner.contentDocument;
        deep.body.innerHTML = '<input id=deep>';
        const state = () => [document.hasFocus(), middle.hasFocus(), deep.hasFocus()].join(',');
        const states = [state()];
        deep.getElementById('deep').focus();
        states.push(state());
        document.getElementById('top').focus();
        states.push(state());
        if (middle.activeElement !== middle.body || deep.activeElement !== deep.body)
            throw Error('a departed child Document kept its old focused area');
        middle.getElementById('middle').focus();
        states.push(state());
        deep.getElementById('deep').focus();
        states.push(state());
        outer.remove();
        states.push(state());
        if (document.implementation.createHTMLDocument('').hasFocus()) throw Error('detached Document focused');
        window.checkFocusState = state;
        return states.join('|');
    })()"#).unwrap();
    assert_eq!(
        result,
        "true,false,false|true,true,true|true,false,false|true,true,false|true,true,true|true,false,false"
    );
    vm.set_document_activity(moli_page_types::DocumentActivity::new(false, true))
        .unwrap();
    assert_eq!(vm.eval("checkFocusState()").unwrap(), "false,false,false");
}

#[cfg(feature = "devtools")]
#[test]
fn tab_navigation_enters_and_leaves_nested_frame_documents() {
    let mut vm = new_storage_html_test_vm("https://sequential-frame-focus.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<button id=before tabindex=1>Before</button>'
            + '<iframe id=outer tabindex=2></iframe><button id=after tabindex=3>After</button>'
            + '<iframe id=empty></iframe><iframe id=skipped tabindex=-1></iframe>';
        const child = document.getElementById('outer').contentDocument;
        child.body.innerHTML = '<iframe id=nested></iframe><button id=child tabindex=4>Child</button>';
        child.getElementById('nested').contentDocument.body.innerHTML = '<input id=deep>';
        document.getElementById('skipped').contentDocument.body.innerHTML = '<input id=excluded>';
        window.focusPath = () => {
            const path = [];
            let doc = document;
            for (let element; element = doc.activeElement;) {
                path.push(element.id || element.tagName);
                doc = element.contentDocument;
                if (!doc) break;
            }
            return path.join('/');
        };
        window.keyTarget = '';
        child.addEventListener('keydown', event => {
            keyTarget = event.target.tagName;
            event.preventDefault();
        }, {once: true});
        document.getElementById('outer').contentWindow.focus();
        "#,
    )
    .unwrap();
    for (modifiers, expected) in [
        (0, "outer/BODY"),
        (0, "outer/child"),
        (0, "outer/nested/deep"),
        (0, "after"),
        (0, "before"),
        (0, "outer/child"),
        (8, "before"),
        (8, "after"),
        (8, "outer/nested/deep"),
        (8, "outer/child"),
    ] {
        vm.dispatch_key_event("keydown", "Tab", "Tab", "", modifiers, false, false)
            .unwrap();
        assert_eq!(vm.eval("focusPath()").unwrap(), expected);
    }
    assert_eq!(vm.eval("keyTarget").unwrap(), "BODY");
}

#[test]
fn tab_navigation_uses_the_object_when_its_document_has_no_tab_stop() {
    let mut vm = new_storage_html_test_vm("https://object-tab.test/");
    vm.eval(
        r#"
        document.body.innerHTML = '<button id=before>Before</button>'
            + '<object id=empty type="text/html" data="/empty.html"></object>'
            + '<object tabindex=-1 type="text/html" data="/skip.html"></object>'
            + '<object id=populated type="text/html" data="/controls.html"></object>'
            + '<button id=after>After</button>';
        const empty = document.getElementById('empty');
        const populated = document.getElementById('populated');
        empty.contentDocument.body.innerHTML = '<button disabled>Disabled</button>';
        populated.contentDocument.body.innerHTML = '<input id=field>';
        window.focusPath = () => document.activeElement === populated
            ? 'populated/' + populated.contentDocument.activeElement.id
            : document.activeElement.id;
        window.keys = [];
        empty.addEventListener('keydown', e => keys.push(e.key));
        document.getElementById('before').focus();
        "#,
    )
    .unwrap();
    for (modifiers, expected) in [
        (0, "empty"),
        (0, "populated/field"),
        (0, "after"),
        (8, "populated/field"),
        (8, "empty"),
        (8, "before"),
    ] {
        vm.dispatch_key_event("keydown", "Tab", "Tab", "", modifiers, false, false)
            .unwrap();
        assert_eq!(vm.eval("focusPath()").unwrap(), expected);
    }
    assert_eq!(vm.eval("keys.join(',')").unwrap(), "Tab,Tab");
}

#[test]
fn document_has_focus_uses_the_branded_receiver_without_reading_author_properties() {
    let mut vm = new_storage_test_vm("https://document-focus-receiver.test/");
    assert_eq!(vm.eval(r#"(() => {
        const hasFocus = Document.prototype.hasFocus;
        for (const receiver of [{defaultView: window}, Object.create(document), new Proxy(document, {}), document.createElement('div')]) {
            let error;
            try { hasFocus.call(receiver); } catch (caught) { error = caught; }
            if (!(error instanceof TypeError)) throw Error('invalid Document receiver accepted');
        }
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        const frame = body.appendChild(document.createElement('iframe'));
        const child = frame.contentWindow;
        const childDocument = frame.contentDocument;
        const input = childDocument.body.appendChild(childDocument.createElement('input'));
        input.focus();
        const poisoned = {get() { throw Error('author focus relationship getter invoked'); }};
        Object.defineProperty(document, 'defaultView', poisoned);
        Object.defineProperty(childDocument, 'defaultView', poisoned);
        Object.defineProperty(child, 'frameElement', poisoned);
        Object.defineProperty(frame, 'ownerDocument', poisoned);
        Object.defineProperty(document, 'activeElement', poisoned);
        return hasFocus.call(document) && hasFocus.call(childDocument);
    })()"#).unwrap(), "true");
}

#[test]
fn changing_elements_inside_a_frame_preserves_document_focus_during_blur() {
    let mut vm = new_storage_html_test_vm("https://document-focus-transition.test/");
    let result = vm
        .eval(
            r#"(() => {
  const outer = document.body.appendChild(document.createElement('iframe'));
  const middle = outer.contentDocument;
  const inner = middle.body.appendChild(middle.createElement('iframe'));
  const deep = inner.contentDocument;
  deep.body.innerHTML = '<input id=a><input id=b>';
  const [a, b] = deep.body.children;
  const states = [];
  const read = () => states.push([
    document.hasFocus(), middle.hasFocus(), deep.hasFocus(),
    document.activeElement === outer, middle.activeElement === inner,
    deep.activeElement.id || deep.activeElement.tagName,
  ].join(','));

  outer.focus({preventScroll: true});
  if (!middle.hasFocus()) throw new Error('frame owner did not focus its Window');
  outer.blur();
  if (middle.hasFocus() || document.activeElement === outer) {
    throw new Error('blurring a frame owner left its Window focused');
  }

  a.focus({preventScroll: true});
  a.addEventListener('blur', read);
  a.addEventListener('focusout', read);
  b.focus({preventScroll: true});
  read();
  b.blur();
  read();
  outer.remove();
  read();
  return states.join('|');
})()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "true,true,true,true,true,BODY|true,true,true,true,true,BODY|",
            "true,true,true,true,true,b|true,true,true,true,true,BODY|",
            "true,false,false,false,false,BODY"
        )
    );
}

#[test]
fn blurring_a_focused_frame_returns_focus_to_the_owners_window() {
    let probe = r#"((target) => {
  const outer = document.body.appendChild(document.createElement('iframe'));
  const middle = outer.contentDocument;
  const nested = target.startsWith('nested');
  const inner = nested ? middle.body.appendChild(middle.createElement('iframe')) : outer;
  const child = inner.contentDocument;
  const input = child.body.appendChild(child.createElement('input'));
  if (target === 'owner') outer.focus({preventScroll: true});
  else input.focus({preventScroll: true});
  if (target === 'empty') {
    input.blur();
    if (document.activeElement !== outer || !child.hasFocus() || child.activeElement !== child.body) {
      throw Error('blurring the input should retain its Window focus');
    }
  }
  const events = [];
  const record = (object, type, label) => object.addEventListener(type, event => {
    if (event.target === object) events.push(label);
  });
  record(input, 'blur', 'input:blur');
  record(outer, 'blur', 'owner:blur');
  record(inner.contentWindow, 'blur', 'child:blur');
  record(window, 'focus', 'top:focus');
  if (nested) record(outer.contentWindow, 'focus', 'middle:focus');
  if (target === 'unfocused') {
    document.body.appendChild(document.createElement('iframe')).blur();
  } else if (target === 'nested-inner') {
    inner.blur();
  } else {
    outer.blur();
  }
  return [
    document.activeElement === document.body, middle.hasFocus(),
    child.hasFocus(), child.activeElement === child.body, events.join(','),
  ].join('|');
})"#;
    for (target, expected) in [
        ("empty", "true|false|false|true|child:blur,top:focus"),
        (
            "input",
            "true|false|false|true|input:blur,child:blur,top:focus",
        ),
        (
            "owner",
            "true|false|false|true|child:blur,top:focus,owner:blur",
        ),
        (
            "nested-inner",
            "false|true|false|true|input:blur,child:blur,middle:focus",
        ),
        (
            "nested-outer",
            "true|false|false|true|input:blur,child:blur,top:focus",
        ),
        ("unfocused", "false|true|true|false|"),
    ] {
        let mut vm = new_storage_html_test_vm("https://frame-blur.test/");
        let result = vm.eval(&format!("{probe}({target:?})")).unwrap();
        assert_eq!(result, expected, "{target}");
    }
}

#[test]
fn reentrant_focus_dispatches_window_events_from_the_focused_frame() {
    let mut vm = new_storage_html_test_vm("https://window-focus-transition.test/");
    let result = vm
        .eval(
            r#"(() => {
  document.body.innerHTML = '<input id=top><iframe id=first></iframe><iframe id=second></iframe>';
  const [topInput, first, second] = document.body.children;
  const addInput = frame => {
    const child = frame.contentDocument;
    return child.body.appendChild(child.createElement('input'));
  };
  const a = addInput(first);
  const b = addInput(second);
  const states = [];
  const read = stage => states.push([
    stage, first.contentDocument.hasFocus(), second.contentDocument.hasFocus(),
    document.activeElement.id,
  ].join(','));

  a.focus({preventScroll: true});
  first.contentWindow.addEventListener('blur', () => read('first window blur'));
  second.contentWindow.addEventListener('focus', () => read('second window focus'));
  window.addEventListener('blur', () => read('top window blur'));
  window.addEventListener('focus', () => read('top window focus'));
  a.addEventListener('blur', () => {
    read('first input blur');
    b.focus({preventScroll: true});
  });
  topInput.focus({preventScroll: true});
  read('after redirect');
  return states.join('|');
})()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "first input blur,true,false,first|first window blur,false,true,second|",
            "second window focus,false,true,second|after redirect,false,true,second"
        )
    );
}

#[test]
fn window_focus_precedes_element_events_during_frame_redirection() {
    let probe = r#"((redirect) => {
  document.body.innerHTML = '<input id=a><iframe id=first></iframe><iframe id=second></iframe>';
  const [a, first, second] = document.body.children;
  const firstDocument = first.contentDocument;
  const secondDocument = second.contentDocument;
  firstDocument.body.innerHTML = '<input id=b><input id=c>';
  secondDocument.body.innerHTML = '<input id=d>';
  const [b, c] = firstDocument.body.children;
  const d = secondDocument.getElementById('d');
  const focus = element => element.focus({preventScroll: true});
  const events = [];
  for (const frame of [first, second]) {
    for (const type of ['focus', 'blur']) {
      frame.contentWindow.addEventListener(type, event => {
        if (event.target !== frame.contentWindow) return;
        const active = frame.contentDocument.activeElement;
        events.push(type === 'focus' ? `${frame.id}:focus:${active.tagName}` : `${frame.id}:blur`);
      });
    }
  }
  b.addEventListener('focus', () => events.push('b:focus'));

  focus(a);
  if (redirect === 'focus' || redirect === 'focusin') {
    b.addEventListener(redirect, () => focus(c));
  } else if (redirect === 'window-blur') {
    window.addEventListener('blur', () => focus(c), {once: true});
  } else if (redirect === 'window-blur-cross-frame') {
    window.addEventListener('blur', () => focus(d), {once: true});
  } else if (redirect === 'window-focus-cross-frame') {
    first.contentWindow.addEventListener('focus', () => focus(d), {once: true});
  } else if (redirect === 'hide-target-in-window-focus') {
    first.contentWindow.addEventListener('focus', () => { b.hidden = true; }, {once: true});
  } else if (redirect === 'element-blur') {
    b.addEventListener('focus', () => b.blur());
  } else if (redirect === 'leave-frame' || redirect === 'return-to-frame') {
    b.addEventListener('focusin', () => focus(d));
    if (redirect === 'return-to-frame') {
      d.addEventListener('focus', () => focus(c));
    }
  }

  focus(b);
  const frame = document.activeElement;
  const child = frame.contentDocument;
  return [
    events.join(','), frame.id, child.activeElement.id || child.activeElement.tagName,
    firstDocument.hasFocus(), secondDocument.hasFocus(),
  ].join('|');
})"#;
    for (redirect, expected) in [
        ("direct", "first:focus:BODY,b:focus|first|b|true|false"),
        ("focus", "first:focus:BODY,b:focus|first|c|true|false"),
        ("focusin", "first:focus:BODY,b:focus|first|c|true|false"),
        ("window-blur", "first:focus:BODY|first|c|true|false"),
        (
            "window-blur-cross-frame",
            "second:focus:BODY|second|d|false|true",
        ),
        (
            "window-focus-cross-frame",
            "first:focus:BODY,first:blur,second:focus:BODY|second|d|false|true",
        ),
        (
            "hide-target-in-window-focus",
            "first:focus:BODY|first|BODY|true|false",
        ),
        (
            "element-blur",
            "first:focus:BODY,b:focus|first|BODY|true|false",
        ),
        (
            "leave-frame",
            "first:focus:BODY,b:focus,first:blur,second:focus:BODY|second|d|false|true",
        ),
        (
            "return-to-frame",
            concat!(
                "first:focus:BODY,b:focus,first:blur,second:focus:BODY,second:blur,",
                "first:focus:BODY|first|c|true|false"
            ),
        ),
    ] {
        let mut vm = new_storage_html_test_vm("https://window-focus-redirection.test/");
        let result = vm.eval(&format!("{probe}({redirect:?})")).unwrap();
        assert_eq!(result, expected, "{redirect}");
    }
}

#[test]
fn window_focus_and_blur_validate_the_receiver_in_the_callee_realm() {
    let mut vm = new_storage_test_vm("https://window-focus-native.test/");
    vm.eval(r#"(() => {
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        const frame = document.createElement('iframe');
        frame.id = 'focus-native-child';
        body.append(frame);
    })()"#).unwrap();
    materialize_single_child_default_realm_for_test(&mut vm, "Window focus child realm");
    assert_eq!(
        vm.eval(
            r#"(() => {
        const frame = document.getElementById('focus-native-child');
        const other = frame.contentWindow;
        const fake = Object.create(Object.getPrototypeOf(other));
        for (const name of ['focus', 'blur']) {
            for (const receiver of [fake, Object.create(other), new Proxy(other, {})]) {
                let error;
                try { Reflect.apply(other[name], receiver, []); } catch (caught) { error = caught; }
                if (!(error instanceof other.TypeError) || error instanceof TypeError)
                    throw Error(name + ' callee realm brand check');
            }
            if (Reflect.apply(other[name], window, []) !== undefined)
                throw Error(name + ' genuine cross-realm Window');
        }
        const transitions = [];
        window.addEventListener('blur', () => transitions.push('top blur'));
        other.addEventListener('focus', () => transitions.push('child focus'));
        const focus = other.focus;
        if (focus() !== undefined || document.activeElement !== frame)
            throw Error('extracted focus must select its child browsing context');
        if (transitions.join(',') !== 'top blur,child focus')
            throw Error('the initial focus transition starts at the top viewport: ' + transitions);
        const input = other.document.body.appendChild(other.document.createElement('input'));
        input.focus();
        other.focus();
        if (other.document.activeElement !== input)
            throw Error('focus on the current Window must preserve its focused control');
        window.focus();
        if (document.activeElement !== document.body || other.document.activeElement !== other.document.body)
            throw Error('focusing the outer Window must select its own viewport');
        other.focus();
        if (document.activeElement !== frame || other.document.activeElement !== other.document.body)
            throw Error('focusing a child Window must select its viewport');
        if (other.blur.call(null) !== undefined) throw Error('null global receiver');
        frame.remove();
        if (other.focus() !== undefined || other.blur() !== undefined)
            throw Error('retired genuine Window should be a safe no-op');
        return true;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn focus_events_use_the_target_windows_realm_and_view() {
    let mut vm = new_storage_html_test_vm("https://focus-event-shape.test/");
    let result = vm
        .eval(
            r#"(() => {
  document.body.innerHTML = '<input id=a><iframe id=frame></iframe>';
  const [a, frame] = document.body.children;
  const w = frame.contentWindow;
  const b = w.document.body.appendChild(w.document.createElement('input'));
  const out = [];
  const element = (label, type) => e => out.push([
    label, type, e.constructor.name, e instanceof FocusEvent, e instanceof w.FocusEvent,
    e.view === window, e.view === w, e.isTrusted, e.bubbles, e.composed,
    e.relatedTarget === a || e.relatedTarget === b
  ].join(':'));
  for (const type of ['focus', 'blur', 'focusin', 'focusout']) {
    a.addEventListener(type, element('a', type));
    b.addEventListener(type, element('b', type));
  }
  const windowEvent = label => e => {
    if (e.target !== e.currentTarget) return;
    if (Object.getPrototypeOf(e) !== e.currentTarget.FocusEvent.prototype)
      out.push(label + ':' + e.type + ':wrong realm');
    out.push([label, e.type, e.constructor.name, e.view === e.target, e.relatedTarget === null,
              e.isTrusted, e.bubbles, e.cancelable, e.composed].join(':'));
  };
  for (const target of [window, w]) {
    for (const type of ['focus', 'blur'])
      target.addEventListener(type, windowEvent(target === window ? 'top' : 'frame'));
  }
  a.focus();
  b.focus();
  a.focus();
  return [document.hasFocus(), w.document.hasFocus(), out.join(' | ')].join(' # ');
})()"#,
        )
        .unwrap();
    assert_eq!(
        result,
        concat!(
            "true # false # ",
            "a:focus:FocusEvent:true:false:true:false:true:false:true:false | ",
            "a:focusin:FocusEvent:true:false:true:false:true:true:true:false | ",
            "a:blur:FocusEvent:true:false:true:false:true:false:true:false | ",
            "a:focusout:FocusEvent:true:false:true:false:true:true:true:false | ",
            "top:blur:FocusEvent:true:true:true:false:false:true | ",
            "frame:focus:FocusEvent:true:true:true:false:false:true | ",
            "b:focus:FocusEvent:false:true:false:true:true:false:true:false | ",
            "b:focusin:FocusEvent:false:true:false:true:true:true:true:false | ",
            "b:blur:FocusEvent:false:true:false:true:true:false:true:false | ",
            "b:focusout:FocusEvent:false:true:false:true:true:true:true:false | ",
            "frame:blur:FocusEvent:true:true:true:false:false:true | ",
            "top:focus:FocusEvent:true:true:true:false:false:true | ",
            "a:focus:FocusEvent:true:false:true:false:true:false:true:false | ",
            "a:focusin:FocusEvent:true:false:true:false:true:true:true:false"
        )
    );
}

#[test]
fn script_focus_uses_the_incumbent_documents_permissions_policy() {
    let mut vm = new_storage_test_vm("https://window-focus-policy.test/");
    vm.eval(r#"(() => {
        const root = document.documentElement || document.appendChild(document.createElement('html'));
        const body = document.body || root.appendChild(document.createElement('body'));
        body.innerHTML = `<input id=focused><iframe id=child allow="focus-without-user-activation 'none'"></iframe>`;
        body.querySelector('input').focus();
    })()"#).unwrap();
    materialize_single_child_default_realm_for_test(&mut vm, "Window focus permissions policy");
    assert_eq!(
        vm.eval(
            r#"(() => {
            const child = document.getElementById('child');
            const input = document.getElementById('focused');
            child.contentDocument.body.innerHTML = '<input id=inner>';
            const state = [];
            child.contentWindow.focus();
            state.push(document.activeElement === child);
            child.contentWindow.eval("document.getElementById('inner').focus()");
            state.push(child.contentDocument.activeElement.id === 'inner');
            input.focus();
            child.contentWindow.eval("window.focus()");
            state.push(document.activeElement === input);
            child.contentWindow.eval("document.getElementById('inner').focus()");
            state.push(document.activeElement === input);
            return state.join(',');
        })()"#
        )
        .unwrap(),
        "true,true,true,true"
    );
}
