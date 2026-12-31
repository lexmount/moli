use super::*;

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[test]
fn media_source_duration_validates_numbers_before_the_closed_state() {
    let mut vm = new_parsed_test_vm(
        "https://media-source-duration-validates-numbers.test/base.html",
        "<!doctype html><body><iframe></iframe>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const realm = document.querySelector('iframe').contentWindow;
  const setter = Object.getOwnPropertyDescriptor(realm.MediaSource.prototype, 'duration').set;
  const source = new MediaSource();
  const marker = {};
  const outcomes = [];
  for (const value of [{valueOf() { throw marker; }}, undefined, NaN, -1, -Infinity, -0, Infinity]) {
    try {
      setter.call(source, value);
      return 'accepted duration';
    } catch (error) {
      if (error === marker) outcomes.push('marker');
      else if (error instanceof realm.TypeError) outcomes.push('type');
      else if (error instanceof realm.DOMException) outcomes.push(error.name);
      else return 'wrong realm';
    }
  }
  if (!Number.isNaN(source.duration) || source.readyState !== 'closed') return 'changed state';
  return outcomes.join('|');
})()
"#,
        )
        .expect("separate duration conversion errors from MediaSource state errors");
    assert_eq!(
        result,
        "marker|type|type|type|type|InvalidStateError|InvalidStateError"
    );
}

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[test]
fn media_source_converts_end_of_stream_errors_before_checking_state() {
    let mut vm = new_parsed_test_vm(
        "https://media-source-converts-end-of-stream.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const source = new MediaSource();
                for (const realm of [window, child]) {
                    const end = realm.MediaSource.prototype.endOfStream;
                    const sentinel = {};
                    let reads = 0;
                    const error = caught(() => end.call(source, {toString() { reads++; throw sentinel; }}));
                    check(reads === 1 && error === sentinel, "conversion before state check");
                    for (const invalid of ["", "Network", "invalid", null, Symbol()]) {
                        check(caught(() => end.call(source, invalid)) instanceof realm.TypeError, "invalid enum");
                    }
                    for (const value of [undefined, "network", "decode"]) {
                        const state = caught(() => end.call(source, value));
                        check(state?.name === "InvalidStateError", "valid enum reaches state check");
                    }
                }
                check(source.readyState === "closed", "unchanged readiness");
                return "ok";
            })()
            "#,
        )
        .unwrap(),
        "ok"
    );
}

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[test]
fn source_buffer_lists_keep_handler_order_and_identity() {
    let mut vm = new_parsed_test_vm(
        "https://source-buffer-lists-keep-handler.test/base.html",
        "<!doctype html><body>",
    );
    let result = vm
        .eval(
            r#"
(() => {
  const source = new MediaSource();
  for (const list of [source.sourceBuffers, source.activeSourceBuffers]) {
    for (const type of ['addsourcebuffer', 'removesourcebuffer']) {
      const key = 'on' + type;
      if (list[key] !== null) return 'initial ' + key;
      const log = [];
      list.addEventListener(type, () => log.push('first'));
      list[key] = () => log.push('stale');
      list.addEventListener(type, () => log.push('last'));
      list[key] = function(event) {
        log.push(this === list && event.target === list ? 'handler' : 'target');
        return false;
      };
      if (list.dispatchEvent(new Event(type, {cancelable: true}))) return 'cancel ' + key;
      list[key] = null;
      list.dispatchEvent(new Event(type));
      if (list[key] !== null || log.join() !== 'first,handler,last,first,last') return key + ':' + log;
    }
  }
  return 'ok';
})()
"#,
        )
        .expect("bind SourceBufferList event handler attributes");
    assert_eq!(result, "ok");
}

#[test]
fn media_source_buffer_interface_exposure_interfaces_have_realm_local_constructors_and_exposure() {
    for url in [
        "https://interface-exposure.test/",
        "http://interface-exposure.test/",
    ] {
        let mut vm = new_storage_test_vm(url);
        assert_eq!(vm.eval(r#"
(() => {
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const names = ["MediaSourceHandle", "SourceBuffer", "SourceBufferList"];
  const parents = {"MediaSourceHandle": null, "SourceBuffer": "EventTarget", "SourceBufferList": "EventTarget"};
  if (!document.documentElement) document.appendChild(document.createElement('html'));
  if (!document.body) document.documentElement.appendChild(document.createElement('body'));
  const child = document.createElement('iframe');
  document.body.appendChild(child);
  const other = child.contentWindow;
  for (const realm of [window, other]) {
    for (const name of names) {
      const C = realm[name];
      assert(typeof C === 'function' && C.name === name && C.length === 0, name + ' constructor');
      assert(C.prototype.constructor === C, name + ' prototype identity');
      assert(Object.getPrototypeOf(C.prototype) === (parents[name] ? realm[parents[name]].prototype : realm.Object.prototype), name + ' prototype inheritance');
      assert(realm[name] === C, name + ' stable lazy materialization');
      for (const invoke of [() => C(), () => new C(), () => Reflect.construct(C, [], function Subclass() {})]) {
        let error;
        try { invoke(); } catch (caught) { error = caught; }
        assert(error instanceof realm.TypeError, name + ' rejects construction in callee realm');
      }
      assert(C !== (realm === window ? other[name] : window[name]), name + ' distinct realm constructors');
    }
  }
  return 'passed';
})()
"#).unwrap(), "passed", "{url}");
    }
}

#[cfg(all(
    feature = "media-ext",
    any(target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
#[test]
fn media_source_receivers_survive_cross_realm_and_prototype_changes() {
    let mut vm = new_parsed_test_vm(
        "https://media-source-signatures.test/",
        "<!doctype html><body><iframe></iframe>",
    );
    let result = vm
        .eval(
            r#"(() => {
        const child = document.querySelector('iframe').contentWindow;
        const source = new child.MediaSource();
        const list = source.sourceBuffers;
        const get = (proto, name) => Object.getOwnPropertyDescriptor(proto, name).get;
        const pairs = [
          [get(MediaSource.prototype, 'readyState'), source, 'closed'],
          [get(MediaSource.prototype, 'sourceBuffers'), source, list],
          [get(SourceBufferList.prototype, 'length'), list, 0]
        ];
        Object.setPrototypeOf(source, null);
        Object.setPrototypeOf(list, null);
        for (const [read, receiver, expected] of pairs) {
          if (read.call(receiver) !== expected) return read.name;
          for (const invalid of [Object.create(receiver), new Proxy(receiver, {})]) {
            try { read.call(invalid); return read.name + '/accepted'; }
            catch (e) { if (!(e instanceof TypeError)) return e.name; }
          }
        }
        return 'ok';
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
