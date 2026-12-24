use super::*;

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
