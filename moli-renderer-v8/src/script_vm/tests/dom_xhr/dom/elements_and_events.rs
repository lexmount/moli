use super::*;

#[test]
fn related_target_accessors_preserve_distinct_brands_on_events() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const peer = document.createElement('div');
        const focusRecord = new FocusEvent('focusout', {relatedTarget: peer});
        const mouseRecord = new PointerEvent('pointerout', {relatedTarget: peer});
        for (const [type, own, foreign] of [[FocusEvent, focusRecord, mouseRecord], [MouseEvent, mouseRecord, focusRecord]]) {
            const get = Object.getOwnPropertyDescriptor(type.prototype, 'relatedTarget').get;
            if (get.call(own) !== peer || get.call(new type('x')) !== null) return type.name;
            try { get.call(foreign); return 'receiver'; }
            catch (e) { if (!(e instanceof TypeError)) throw e; }
        }
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn event_modifier_state_constructor_keeps_each_modifier_independent() {
    let mut vm = new_storage_test_vm("https://event-modifiers.test/");
    let result = vm
        .eval(
            r#"
(() => {
  const modifiers = [
    ['Control', 'ctrlKey'], ['Shift', 'shiftKey'], ['Alt', 'altKey'], ['Meta', 'metaKey'],
    ...['AltGraph', 'CapsLock', 'Fn', 'FnLock', 'Hyper', 'NumLock', 'ScrollLock',
        'Super', 'Symbol', 'SymbolLock'].map(name => [name, 'modifier' + name])
  ];
  for (const Ctor of [KeyboardEvent, MouseEvent, WheelEvent, PointerEvent, DragEvent]) {
    const empty = new Ctor('event');
    for (const [key, member] of modifiers) {
      if (empty.getModifierState(key)) return Ctor.name + ': default ' + key;
      const event = new Ctor('event', {[member]: true});
      for (const [queried] of modifiers) {
        if (event.getModifierState(queried) !== (queried === key)) {
          return Ctor.name + ': ' + key + ' changed ' + queried;
        }
      }
      for (const value of [false, 0, '', null, undefined]) {
        if (new Ctor('event', {[member]: value}).getModifierState(key)) {
          return Ctor.name + ': boolean conversion ' + key;
        }
      }
      const truthy = {valueOf() { throw new Error('boolean conversion called valueOf'); }};
      if (!new Ctor('event', {[member]: truthy}).getModifierState(key)) return 'truthy ' + key;
      if (member.startsWith('modifier') && member in event) return 'exposed init member ' + member;
    }
    for (const key of ['control', 'Unknown', '', 'Alt\0Graph']) {
      if (empty.getModifierState(key)) return 'unknown modifier ' + key;
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("event modifier constructor probe should run");
    assert_eq!(result, "ok");
}

#[test]
fn detached_html_elements_reflect_common_attributes() {
    let mut vm = new_storage_test_vm("https://detached-reflected-attrs.test/path/page.html");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><body>' +
      '<input id="input" name="token" value="seed" checked disabled>' +
      '<img id="img" name="hero" src="img/a.png">' +
      '<script id="script" src="/app.js"></script>' +
      '<iframe id="frame" name="child" src="child.html"></iframe>' +
      '<button id="button" name="go" value="yes" disabled></button>' +
      '<textarea id="textarea" name="bio"></textarea>' +
      '<select id="select" name="choice"><option id="option" value="a" disabled>A</option></select>' +
      '<section id="section"></section>' +
    '</body></html>',
    'text/html'
  );
  const input = doc.getElementById('input');
  const img = doc.getElementById('img');
  const script = doc.getElementById('script');
  const frame = doc.getElementById('frame');
  const button = doc.getElementById('button');
  const textarea = doc.getElementById('textarea');
  const select = doc.getElementById('select');
  const option = doc.getElementById('option');
  const section = doc.getElementById('section');
  const created = doc.createElement('input');
  created.name = 'created-name';
  created.value = 42;
  created.checked = true;
  created.disabled = true;
  input.checked = false;
  input.disabled = false;
  img.src = '/asset.png';
  button.disabled = false;
  textarea.value = 'typed';
  select.value = 'b';
  option.disabled = false;
  return [
    input.name,
    input.value,
    input.checked,
    input.disabled,
    input.getAttribute('checked') === null,
    input.getAttribute('disabled') === null,
    created.name,
    created.value,
    created.checked,
    created.disabled,
    created.getAttribute('checked'),
    created.getAttribute('disabled'),
    img.name,
    img.getAttribute('src'),
    img.src,
    script.getAttribute('src'),
    script.src,
    frame.name,
    frame.getAttribute('src'),
    frame.src,
    button.name,
    button.value,
    button.disabled,
    button.getAttribute('disabled') === null,
    textarea.name,
    textarea.value,
    textarea.getAttribute('value'),
    select.name,
    select.value,
    select.getAttribute('value'),
    option.value,
    option.disabled,
    option.getAttribute('disabled') === null,
    'name' in section,
    typeof section.value,
    typeof section.checked,
    typeof section.src
  ].join('|');
})()
"#,
        )
        .expect("detached HTML elements should reflect common attributes");

    assert_eq!(
        result,
        "token|seed|false|false|false|true|created-name|42|true|true|||hero|/asset.png|https://detached-reflected-attrs.test/asset.png|/app.js|https://detached-reflected-attrs.test/app.js|child|child.html|https://detached-reflected-attrs.test/path/child.html|go|yes|false|true|bio|typed||choice|||a|false|true|false|undefined|undefined|undefined"
    );
}

#[test]
fn live_element_name_accessor_is_writable() {
    let mut vm = new_storage_test_vm("https://live-name-attr.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const input = document.createElement('input');
  input.name = 'live-token';
  return [input.name, input.getAttribute('name')].join('|');
})()
"#,
        )
        .expect("live element name accessor should evaluate");

    assert_eq!(result, "live-token|live-token");
}

#[test]
fn option_name_assignment_is_an_expando_and_does_not_reflect_the_content_attribute() {
    let mut vm = new_storage_test_vm("https://option-name.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const option = document.createElement('option');
  option.setAttribute('name', 'content-name');
  const before = option.name;
  option.name = 'expando-name';
  const descriptor = Object.getOwnPropertyDescriptor(option, 'name');
  return JSON.stringify({
    prototypeHasName: Object.prototype.hasOwnProperty.call(HTMLOptionElement.prototype, 'name'),
    before: before === undefined ? 'undefined' : before,
    expando: option.name,
    attribute: option.getAttribute('name'),
    descriptor: [
      descriptor.value,
      descriptor.enumerable,
      descriptor.writable,
      descriptor.configurable
    ]
  });
})()
"#,
        )
        .expect("option name expando probe should evaluate");

    assert_eq!(
        result,
        r#"{"prototypeHasName":false,"before":"undefined","expando":"expando-name","attribute":"content-name","descriptor":["expando-name",true,true,true]}"#
    );
}

#[test]
fn detached_child_document_elements_expose_focus_and_blur() {
    let mut vm = new_storage_test_vm("https://child-window-detached-focus.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const frame = document.createElement('iframe');
  frame.srcdoc = '<body></body>';
  (document.body || document.documentElement || document).appendChild(frame);
  const input = frame.contentDocument.createElement('input');
  let status = 'ok';
  try {
    input.focus();
    input.blur();
  } catch (error) {
    status = error && error.message;
  }
  return [
    input instanceof HTMLElement,
    input instanceof frame.contentWindow.HTMLElement,
    input instanceof frame.contentWindow.HTMLInputElement,
    Object.getPrototypeOf(input) === frame.contentWindow.HTMLInputElement.prototype,
    typeof input.focus,
    typeof input.blur,
    status
  ].join('|');
})()
"#,
        )
        .expect("detached child document elements should expose focus/blur");

    assert_eq!(result, "false|true|true|true|function|function|ok");
}

#[test]
fn dom_parser_detached_elements_dispatch_local_events() {
    let mut vm = new_storage_test_vm("https://dom-parser-detached-events.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString(
    '<html><body><div id="parent"><button id="button"></button></div></body></html>',
    'text/html'
  );
  const parent = doc.getElementById('parent');
  const button = doc.getElementById('button');
  const order = [];
  parent.addEventListener('click', (event) => {
    order.push('capture:' + (event.target === button) + ':' + (event.currentTarget === parent));
  }, true);
  button.addEventListener('click', (event) => {
    order.push('target:' + (event.target === button) + ':' + (event.currentTarget === button) + ':' + (event.composedPath()[0] === button));
  });
  parent.addEventListener('click', () => order.push('bubble'));
  button.click();
  return order.join('|');
})()
"#,
        )
        .expect("DOMParser detached elements should dispatch local click events");

    assert_eq!(result, "capture:true:true|target:true:true:true|bubble");
}

#[test]
fn dom_parser_detached_insertion_does_not_dispatch_iframe_load() {
    let mut vm = new_storage_test_vm("https://dom-parser-detached-iframe-load-guard.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const text = doc.createTextNode('not an iframe');
  Object.defineProperty(text, 'localName', { value: 'iframe' });
  let textLoads = 0;
  text.addEventListener('load', () => ++textLoads);
  doc.body.appendChild(text);

  const iframe = doc.createElement('iframe');
  let iframeLoads = 0;
  iframe.addEventListener('load', () => ++iframeLoads);
  doc.body.appendChild(iframe);
  return `${textLoads}|${iframeLoads}`;
})()
"#,
        )
        .expect("a Document without a browsing context should not load inserted iframes");

    assert_eq!(result, "0|0");
}

#[test]
fn dom_parser_iframes_have_no_content_window_or_document() {
    let mut vm = new_storage_test_vm("https://dom-parser-inert-window.test/");
    assert_eq!(vm.eval(r#"
        const doc = new DOMParser().parseFromString('<body><iframe src="data:text/html,<p>foreign</p>"></iframe></body>', 'text/html');
        const frame = doc.querySelector('iframe');
        const getter = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'contentDocument').get;
        JSON.stringify([doc.defaultView, frame.contentWindow, frame.contentDocument, getter.call(frame), frame.getSVGDocument(), frames.length])
    "#).unwrap(), "[null,null,null,null,null,0]");
}

#[test]
fn dom_parser_detached_iframe_adoption_does_not_dispatch_load() {
    let mut vm = new_storage_test_vm("https://dom-parser-detached-iframe-import-sync.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const sourceDoc = new DOMParser().parseFromString(
    '<html><body><iframe></iframe></body></html>',
    'text/html'
  );
  const targetDoc = new DOMParser().parseFromString('<html><body></body></html>', 'text/html');
  const source = sourceDoc.querySelector('iframe');
  let sourceListenerLoads = 0;
  const handlerTargets = [];
  source.onload = function() {
    handlerTargets.push(this.ownerDocument === targetDoc ? 'imported' : 'source');
  };
  source.addEventListener('load', () => ++sourceListenerLoads);
  targetDoc.body.appendChild(source);
  const imported = targetDoc.querySelector('iframe');

  return [
    !!imported,
    sourceListenerLoads,
    handlerTargets.join(','),
    source.contentDocument === imported.contentDocument,
    source.contentWindow === imported.contentWindow
  ].join('|');
})()
"#,
        )
        .expect("DOMParser detached iframe import source sync should evaluate");

    assert_eq!(result, "true|0||true|true");
}

#[test]
fn dom_parser_detached_event_target_handles_remove_once_prevent_default_and_exceptions() {
    let mut vm = new_storage_test_vm("https://dom-parser-detached-events-edge.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body><div id="target"></div></body></html>', 'text/html');
  const target = doc.getElementById('target');
  const out = [];
  function removed() { out.push('removed'); }
  target.addEventListener('custom', removed);
  target.removeEventListener('custom', removed);
  target.addEventListener('custom', { handleEvent() { out.push('object-once'); } }, { once: true });
  target.dispatchEvent(new Event('custom'));
  target.dispatchEvent(new Event('custom'));
  target.addEventListener('cancelable', (event) => event.preventDefault());
  const allowed = target.dispatchEvent(new Event('cancelable', { cancelable: true }));
  target.addEventListener('boom', () => { throw new Error('detached listener boom'); });
  target.addEventListener('boom', () => out.push('after-throw'));
  const boomAllowed = target.dispatchEvent(new Event('boom'));
  return [out.join(','), allowed, boomAllowed].join('|');
})()
"#,
        )
        .expect("DOMParser detached event dispatch should match EventTarget edge behavior");

    assert_eq!(result, "object-once,after-throw|false|true");
}

#[test]
fn constructed_event_target_exposes_composed_path_during_dispatch() {
    let mut vm = new_storage_test_vm("https://event-target-constructible.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const target = new EventTarget();
  const event = new Event('custom');
  const observed = [];
  target.addEventListener('custom', (event) => {
    observed.push(event.target === target);
    observed.push(event.currentTarget === target);
    observed.push(event.composedPath().length);
    observed.push(event.composedPath()[0] === target);
    event.initEvent('mutated', true, true);
    observed.push(event.type);
    observed.push(event.bubbles);
    observed.push(event.cancelable);
  }, { once: true });
  const allowed = target.dispatchEvent(event);
  observed.push(allowed);
  observed.push(event.currentTarget === null);
  observed.push(event.composedPath().length);
  target.dispatchEvent(event);
  return observed.join('|');
})()
"#,
        )
        .expect("constructed EventTarget should expose composedPath while dispatching");

    assert_eq!(result, "true|true|1|true|custom|false|false|true|true|0");
}

#[test]
fn dom_parser_detached_event_handler_properties_dispatch_through_local_events() {
    let mut vm = new_storage_test_vm("https://dom-parser-detached-handler-properties.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const doc = new DOMParser().parseFromString('<html><body><button id="target"></button></body></html>', 'text/html');
  const target = doc.getElementById('target');
  const out = [];
  out.push(target.onclick === null);
  target.onclick = function(event) {
    out.push('first:' + (this === target) + ':' + event.type + ':' + (event.currentTarget === target));
  };
  out.push(typeof target.onclick);
  target.click();
  target.onclick = function() { out.push('second'); };
  target.addEventListener('click', () => out.push('listener'));
  target.click();
  target.onclick = null;
  out.push(target.onclick === null);
  target.click();
  return out.join('|');
})()
"#,
        )
        .expect("DOMParser detached event handler properties should dispatch local events");

    assert_eq!(
        result,
        "true|function|first:true:click:true|second|listener|true|listener"
    );
}

#[test]
fn fractional_page_coordinates_survive_mouse_event_dispatch() {
    let mut vm = new_parsed_test_vm("https://events.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const mouse = new MouseEvent('mousemove', {clientX: 1.25, clientY: -2.75});
  const page = e => [e.pageX, e.pageY].join(',');
  const points = [page(mouse)];
  document.body.addEventListener('mousemove', e => points.push(page(e)));
  document.body.dispatchEvent(mouse);
  points.push(page(mouse));
  return points.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "1.25,-2.75|1.25,-2.75|1.25,-2.75");
}

#[test]
fn child_body_handlers_target_the_child_window_and_use_its_global() {
    let mut vm = new_parsed_test_vm("https://events.test/", "<!doctype html><body>");
    let result = vm.eval(
        r#"
(() => {
  const child = document.body.appendChild(document.createElement('iframe')).contentWindow;
  child.document.body.setAttribute('onresize', 'window.observed = [this === window, event.target === window]');
  child.dispatchEvent(new child.Event('resize'));
  return [...child.observed, window.observed === undefined].join('|');
})()
"#,
    ).unwrap();
    assert_eq!(result, "true|true|true");
}

#[test]
fn legacy_event_names_do_not_duplicate_listener_delivery() {
    let mut vm = new_parsed_test_vm("https://events.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const node = document.createElement('div');
  const log = [];
  const legacy = () => log.push('legacy');
  node.addEventListener('webkitTransitionEnd', legacy, {once:true});
  node.addEventListener('transitionend', () => log.push('modern'));
  for (const type of ['transitionend','webkitTransitionEnd','webkitTransitionEnd','transitionend'])
    node.dispatchEvent(new Event(type));
  return log.join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "modern|legacy|modern");
}

#[test]
fn throwing_foreign_listener_keeps_the_dispatch_snapshot_live() {
    let mut vm = new_parsed_test_vm(
        "https://events.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    let result = vm.eval(
        r#"
(() => {
  const child = document.querySelector('iframe').contentWindow;
  const log = child.log = [];
  child.onerror = () => true;
  const event = new Event('probe');
  document.addEventListener('probe', child.Function('log.push("child"); throw Error("test")'), {once:true});
  document.addEventListener('probe', e => log.push('parent', e === event));
  const ok = document.dispatchEvent(event);
  return log.concat(ok).join('|');
})()
"#,
    ).unwrap();
    assert_eq!(result, "child|parent|true|true");
}

#[test]
fn onclick_cancels_only_for_the_boolean_false_value() {
    let mut vm = new_parsed_test_vm("https://events.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const node = document.createElement('div');
  return [0, '', null, new Boolean(false), false].map(value => {
    node.onclick = () => value;
    return node.dispatchEvent(new MouseEvent('click', {cancelable:true}));
  }).join(',');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true,true,true,true,false");
}

#[test]
fn popstate_visual_transition_is_snapshotted_during_construction() {
    let mut vm = new_parsed_test_vm("https://events.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const state = {step:1};
  const init = {state, hasUAVisualTransition:true};
  const event = new PopStateEvent('popstate', init);
  init.hasUAVisualTransition = false;
  init.state = null;
  return [event.state === state, event.hasUAVisualTransition,
          new PopStateEvent('popstate').hasUAVisualTransition].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "true|true|false");
}

#[test]
fn link_rel_list_is_live_across_attribute_replacement() {
    let mut vm = new_parsed_test_vm("https://html.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const link = document.createElement('link');
  const list = link.relList;
  link.rel = 'next next prev';
  const tokens = Array.from(list).join(' ');
  link.removeAttribute('rel');
  const empty = list.length === 0;
  list.add('author');
  return [tokens, empty, list === link.relList, link.rel].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "next prev|true|true|author");
}

#[test]
fn abort_listener_removal_applies_to_the_current_dispatch() {
    let mut vm = new_parsed_test_vm("https://events.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const controller = new AbortController();
  const signal = controller.signal;
  const log = [];
  const later = () => log.push('late');
  signal.addEventListener('abort', () => {
    log.push('first:' + signal.reason);
    signal.removeEventListener('abort', later);
    controller.abort('second');
  }, {once:true});
  signal.addEventListener('abort', later);
  controller.abort('reason');
  return [...log, signal.aborted, signal.reason].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "first:reason|true|reason");
}

#[test]
fn custom_event_legacy_initializer_cannot_overwrite_an_active_dispatch() {
    let mut vm = new_parsed_test_vm("https://events.test/", "<!doctype html><body>");
    let result = vm
        .eval(
            r#"
(() => {
  const target = new EventTarget();
  const event = new CustomEvent('old', {detail:{step:1}});
  target.addEventListener('old', e => e.initCustomEvent('ignored', true, false, null));
  target.dispatchEvent(event);
  const before = [event.type, event.detail.step];
  event.initCustomEvent('new', false, true, {step:2});
  return [...before, event.type, event.detail.step, event.cancelable].join('|');
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "old|1|new|2|true");
}
