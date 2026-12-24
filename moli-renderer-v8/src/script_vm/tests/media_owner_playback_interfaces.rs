use super::*;

#[test]
fn media_session_position_state_converts_and_validates_before_storage() {
    let mut vm = new_parsed_test_vm(
        "https://media-session-position-state-converts-and.test/",
        r#"<!doctype html><body><iframe id=child></iframe>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                const child = document.querySelector("iframe").contentWindow;
                const caught = fn => { try { fn(); } catch (error) { return error; } };
                const session = navigator.mediaSession;
                for (const realm of [window, child]) {
                    const set = realm.MediaSession.prototype.setPositionState;
                    check(set.length === 0, "optional state argument");
                    for (const state of [undefined, null, {}, {duration: 0}, {duration: Infinity, position: 30},
                                         {duration: "20", position: "20", playbackRate: -2}]) {
                        check(set.call(session, state) === undefined, "accepted state");
                    }
                    for (const state of [{position: 0}, {duration: -1}, {duration: NaN},
                                         {duration: 2, position: -1}, {duration: 2, position: 3},
                                         {duration: Infinity, position: Infinity},
                                         {duration: 2, playbackRate: -0}, {duration: 2, playbackRate: Infinity}]) {
                        check(caught(() => set.call(session, state)) instanceof realm.TypeError,
                              "invalid playback state");
                    }
                    const order = [], sentinel = {};
                    const failure = caught(() => set.call(session, {
                        get duration() { order.push("duration"); return 5; },
                        get playbackRate() { order.push("rate"); throw sentinel; },
                        get position() { order.push("position"); return 0; },
                    }));
                    check(failure === sentinel && order.join() === "duration,rate", "abrupt conversion");
                    check(set.call(session) === undefined, "clear position state");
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
fn media_owner_playback_interfaces_preserve_native_inheritance_and_realm_contracts() {
    for url in [
        "https://media-owner-playback-interfaces.test/",
        "http://media-owner-playback-interfaces.test/",
        "http://localhost/",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm(url);
        vm.eval("document.body.innerHTML = '<iframe id=child></iframe>'")
            .unwrap();
        let result = vm
            .eval(
                r#"(() => {
  const assert = (ok, message) => { if (!ok) throw Error(message); };
  const interfaces = [
    ['MediaStreamTrack', 'EventTarget'],
    ['CanvasCaptureMediaStreamTrack', 'MediaStreamTrack'],
    ['MediaSession', 'Object'],
    ['TimeRanges', 'Object'],
    ['VideoPlaybackQuality', 'Object']
  ];
  for (const realm of [window, document.getElementById('child').contentWindow]) {
    for (const [name, parentName] of interfaces) {
      const constructor = realm[name], parent = realm[parentName];
      assert(typeof constructor === 'function' && constructor.name === name && constructor.length === 0,
        name + ' interface object');
      const descriptor = Object.getOwnPropertyDescriptor(realm, name);
      assert(descriptor.writable && descriptor.configurable && !descriptor.enumerable,
        name + ' global descriptor');
      assert(Object.getPrototypeOf(constructor.prototype) === parent.prototype,
        name + ' prototype inheritance');
      assert(Object.getPrototypeOf(constructor) ===
        (parentName === 'Object' ? realm.Function.prototype : parent),
        name + ' interface inheritance');
      assert(constructor.prototype.constructor === constructor, name + ' prototype constructor');
      const tag = Object.getOwnPropertyDescriptor(constructor.prototype, Symbol.toStringTag);
      assert(tag.value === name && !tag.writable && !tag.enumerable && tag.configurable,
        name + ' prototype tag');
      for (const call of [() => constructor(), () => new constructor()]) {
        let error;
        try { call(); } catch (caught) { error = caught; }
        assert(error instanceof realm.TypeError,
          name + ' rejects direct construction in the callee realm');
        if (realm !== window) assert(!(error instanceof TypeError), name + ' foreign error realm');
      }
    }
  }
  return 'ok';
})()"#,
            )
            .unwrap();
        assert_eq!(result, "ok", "{url}");
    }
}

#[test]
fn media_key_event_handlers_replace_and_clear_the_native_listener() {
    let mut vm = new_storage_html_test_vm("https://media-key-handlers.test/");
    let result = vm
        .eval(
            r#"
        (() => {
            for (const type of ['encrypted', 'waitingforkey']) {
                const name = 'on' + type;
                const desc = Object.getOwnPropertyDescriptor(HTMLMediaElement.prototype, name);
                if (!desc || !desc.enumerable || !desc.configurable) return name + ' descriptor';
                const div = document.createElement('div');
                div.setAttribute(name, 'this.inlineHit = true');
                div.dispatchEvent(new Event(type));
                if (div.inlineHit || name in div) return name + ' leaked to div';
                try {
                    desc.get.call(div);
                    return name + ' wrong receiver';
                } catch (error) {
                    if (!(error instanceof TypeError)) throw error;
                }
                for (const tag of ['audio', 'video']) {
                    const media = document.createElement(tag);
                    if (media[name] !== null) return name + ' default';
                    const trace = [];
                    media[name] = () => trace.push('old');
                    const handler = function (event) {
                        if (this === media && event.target === media) trace.push(event.type);
                    };
                    media[name] = handler;
                    if (media[name] !== handler) return name + ' identity';
                    media.dispatchEvent(new Event(type));
                    media[name] = null;
                    media.dispatchEvent(new Event(type));
                    if (trace.join() !== type) return name + ' replacement';
                }
            }
            return 'ok';
        })()
    "#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
