use super::*;

const PROBE: &str = include_str!("simple_event_target_handlers.js");

#[test]
fn simple_event_target_listener_storage_is_private_and_separate_for_each_instance() {
    let mut vm = new_parsed_test_vm(
        "https://simple-event-target-storage.test/",
        "<body><iframe id=child></iframe></body>",
    );
    vm.exec(PROBE, None).unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
      for (const w of [window, document.getElementById('child').contentWindow]) {
        const first = new w.XMLHttpRequest(), second = new w.XMLHttpRequest();
        const channel = new w.MessageChannel();
        const targets = [
          new w.EventTarget(), new w.EventTarget(),
          new w.FileReader(), new w.FileReader(),
          first, second, first.upload, second.upload,
          new w.AbortController().signal, new w.AbortController().signal,
          channel.port1, channel.port2,
          new w.VTTCue(0, 1, ''), new w.VTTCue(0, 1, ''),
          w.performance, w.screen.orientation, w.visualViewport,
        ];
        try { checkListenerIsolation(targets, w); }
        finally { channel.port1.close(); channel.port2.close(); }
      }
      return true;
    })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn media_key_handlers_keep_listener_order_until_reactivated() {
    let mut vm = new_parsed_test_vm(
        "https://media-key-handlers-keep-listener-order.test/",
        r#"<!doctype html><body>"#,
    );
    assert_eq!(
        vm.eval(
            r#"
            (() => {
                const check = (ok, message) => { if (!ok) throw new Error(message); };
                for (const [tag, type] of [["video", "encrypted"], ["audio", "waitingforkey"]]) {
                    const media = document.createElement(tag);
                    const name = "on" + type, order = [];
                    media.addEventListener(type, () => order.push("before"));
                    media[name] = () => order.push("old");
                    media.addEventListener(type, () => order.push("after"));
                    media[name] = function(event) {
                        check(this === media && event.currentTarget === media, "handler target");
                        order.push("replacement");
                        return false;
                    };
                    const event = new Event(type, {cancelable: true});
                    check(!media.dispatchEvent(event) && event.defaultPrevented, "cancellation");
                    check(order.join() === "before,replacement,after", "stable position");
                    order.length = 0;
                    media[name] = null;
                    media[name] = () => { order.push("new"); return 0; };
                    check(media.dispatchEvent(new Event(type, {cancelable: true})), "only false cancels");
                    check(order.join() === "before,after,new", "new listener position");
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
fn indexed_db_handlers_share_synthetic_and_native_listener_order() {
    let mut vm = new_storage_page_task_executor_test_vm("https://idb-handler-order.test/");
    vm.exec(PROBE, None).unwrap();
    vm.eval(
        r#"(() => {
          const trace = [];
          globalThis.__idbHandlerOrder = 'pending';
          const open = indexedDB.open('handler-order', 1);
          for (const type of ['success', 'error', 'blocked', 'upgradeneeded']) {
            checkHandlerDispatch(open, type);
          }
          checkUnregisteredHandler(open);
          open.onupgradeneeded = () => open.result.createObjectStore('values');
          open.addEventListener('success', () => trace.push('open-before'));
          open.onsuccess = () => {
            trace.push('open-handler');
            const db = open.result;
            const tx = db.transaction('values');
            const request = tx.objectStore('values').get('missing');
            checkListenerIsolation([db, tx, request, open]);
            for (const [target, types] of [
              [db, ['abort', 'close', 'error', 'versionchange']],
              [tx, ['abort', 'complete', 'error']],
              [request, ['success', 'error']],
            ]) {
              for (const type of types) checkHandlerDispatch(target, type);
              checkUnregisteredHandler(target);
            }
            request.addEventListener('success', () => trace.push('request-before'));
            request.onsuccess = () => trace.push('request-handler');
            request.addEventListener('success', () => trace.push('request-after'));
            tx.addEventListener('complete', () => trace.push('tx-before'));
            tx.oncomplete = () => trace.push('tx-handler');
            tx.addEventListener('complete', () => {
              trace.push('tx-after');
              globalThis.__idbHandlerOrder = JSON.stringify(trace);
              db.close();
            });
          };
          open.addEventListener('success', () => trace.push('open-after'));
          return 'scheduled';
        })()"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("String(__idbHandlerOrder)")
            .unwrap(),
        r#"["open-before","open-handler","open-after","request-before","request-handler","request-after","tx-before","tx-handler","tx-after"]"#
    );
}

#[test]
fn xhr_native_dispatch_uses_registered_handlers_without_property_reads() {
    let mut vm = new_storage_test_vm("https://xhr-handler-order.test/");
    assert_eq!(
        vm.eval(
            r#"(() => {
              const xhr = new XMLHttpRequest();
              const trace = [];
              xhr.addEventListener('readystatechange', () => trace.push('before'));
              xhr.onreadystatechange = () => trace.push('handler');
              xhr.addEventListener('readystatechange', () => trace.push('after'));
              Object.defineProperty(xhr, 'onreadystatechange', {
                get() { throw new Error('native dispatch read handler property'); }
              });
              xhr.open('GET', '/resource');
              return JSON.stringify(trace);
            })()"#,
        )
        .unwrap(),
        r#"["before","handler","after"]"#
    );
}

#[test]
fn simple_window_handlers_share_dispatch_and_mutation_semantics() {
    let mut vm = new_storage_test_vm("https://simple-window-handlers.test/");
    vm.exec(PROBE, None).unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
              const popups = [open(), open()];
              try {
                for (const target of popups) {
                  checkHandlerDispatch(target, 'message');
                  checkUnregisteredHandler(target);
                }
                checkListenerIsolation(popups);
                return true;
              } finally { for (const popup of popups) popup.close(); }
            })()"#,
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn borrowed_screens_share_the_native_orientation_and_change_handler() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    let result = vm.eval(r#"(() => {
        const display = screen;
        const direction = screen.orientation;
        const displayProto = Object.getPrototypeOf(display);
        const directionProto = Object.getPrototypeOf(direction);
        if (Reflect.get(displayProto, 'orientation', display) !== direction || Reflect.get(displayProto, 'width', display) !== display.width) return 'screen';
        if (Reflect.get(directionProto, 'type', direction) !== direction.type || Reflect.get(directionProto, 'angle', direction) !== direction.angle) return 'orientation';
        let calls = 0;
        function listener(e) { if (this === direction && e.target === direction) calls++; }
        Reflect.set(directionProto, 'onchange', listener, direction);
        if (direction.onchange !== listener) return 'assignment';
        direction.dispatchEvent(new Event('change'));
        direction.onchange = null;
        direction.dispatchEvent(new Event('change'));
        if (Reflect.get(directionProto, 'onchange', direction) !== null || calls !== 1) return 'delivery';
        return 'ok';
    })()"#).unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn simple_event_target_handlers_share_dispatch_and_mutation_semantics() {
    let mut vm = new_parsed_test_vm(
        "https://simple-event-target-handlers.test/",
        "<body><iframe id=child></iframe></body>",
    );
    vm.exec(PROBE, None).unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
              for (const w of [window, document.getElementById('child').contentWindow]) {
                const video = w.document.createElement('video');
                const track = video.addTextTrack('subtitles');
                const reader = new w.FileReader();
                const notification = new w.Notification('handlers');
                const targets = [
                  [w.performance, 'resourcetimingbufferfull'],
                  [w.screen.orientation, 'change'],
                  [new w.VTTCue(0, 1, ''), 'enter'],
                  [new w.VTTCue(0, 1, ''), 'exit'],
                  [track, 'cuechange'],
                  [video.textTracks, 'addtrack'],
                  [video.textTracks, 'removetrack'],
                  [new w.IdleDetector(), 'change'],
                  [new w.OfflineAudioContext(1, 8, 8000), 'complete'],
                  [w.visualViewport, 'resize'],
                  [w.visualViewport, 'scroll'],
                  [w.visualViewport, 'scrollend'],
                  ...['loadstart', 'progress', 'load', 'loadend', 'error', 'abort'].map(type => [reader, type]),
                  ...['click', 'show', 'error', 'close'].map(type => [notification, type]),
                ];
                for (const [target, type] of targets) {
                  checkHandlerDispatch(target, type, w);
                  checkUnregisteredHandler(target, w);
                }
                checkUnregisteredHandler(new w.EventTarget(), w);
              }
              return true;
            })()"#,
        )
        .unwrap(),
        "true"
    );
}
