use super::*;

fn new_cross_realm_file_reader_test_vm(url: &str) -> crate::runtime::PageVmTaskExecutorTestHarness {
    let mut vm = new_storage_page_task_executor_test_vm(url);
    vm.eval(
        r#"
        document.body.innerHTML = '<iframe></iframe>';
        globalThis.foreign = document.querySelector('iframe').contentWindow;
        globalThis.reader = new foreign.FileReader();
    "#,
    )
    .unwrap();
    vm
}

#[test]
fn file_reader_prototype_handlers_share_cross_realm_state_and_listener_order() {
    let mut vm = new_cross_realm_file_reader_test_vm("https://file-reader-handlers.test/");
    assert_eq!(vm.eval(r#"(() => {
      const assert = (ok, name) => {if (!ok) throw Error(name);};
      const names = ['onloadstart','onprogress','onload','onabort','onerror','onloadend'];
      for (const callee of [window, foreign]) {
        for (const name of names) {
          const d = Object.getOwnPropertyDescriptor(callee.FileReader.prototype, name);
          assert(d.enumerable && d.configurable && d.get.length === 0 && d.set.length === 1, name + '/descriptor');
          assert(!Object.hasOwn(reader, name) && d.get.call(reader) === null, name + '/prototype');
          const handler = () => {};
          d.set.call(reader, handler);
          assert(reader[name] === handler && d.get.call(reader) === handler, name + '/native-state');
          let objectHandlerCalls = 0;
          const nonCallable = {handleEvent() {objectHandlerCalls++;}};
          d.set.call(reader, nonCallable);
          assert(d.get.call(reader) === nonCallable, name + '/object-handler');
          reader.dispatchEvent(new Event(name.slice(2)));
          assert(objectHandlerCalls === 0, name + '/object-is-not-event-listener');
          d.set.call(reader, 42);
          assert(d.get.call(reader) === null, name + '/primitive-handler');
          let traps = 0;
          const author = new Proxy(reader, {get() {traps++; throw 42;}, getPrototypeOf() {traps++; throw 42;}});
          const revoked = Proxy.revocable(reader, {}); revoked.revoke();
          for (const receiver of [{}, Object.create(reader), author, revoked.proxy]) {
            for (const callback of [() => d.get.call(receiver), () => d.set.call(receiver, handler)]) {
              let error; try {callback();} catch (caught) {error = caught;}
              assert(error && Object.getPrototypeOf(error) === callee.TypeError.prototype && traps === 0, name + '/receiver');
            }
          }
        }
      }
      assert(Reflect.get(FileReader.prototype, 'readyState', reader) === 0 &&
        Reflect.get(FileReader.prototype, 'result', reader) === null &&
        Reflect.get(FileReader.prototype, 'error', reader) === null, 'native getter state');
      const calls = [], listener = () => calls.push('listener');
      FileReader.prototype.addEventListener.call(reader, 'load', listener);
      reader.onload = () => calls.push('handler');
      reader.addEventListener('load', () => calls.push('tail'));
      reader.dispatchEvent(new Event('load'));
      assert(calls.join() === 'listener,handler,tail', 'ordered handler insertion');
      reader.onload = () => calls.push('replacement');
      FileReader.prototype.removeEventListener.call(reader, 'load', listener);
      calls.length = 0; reader.dispatchEvent(new Event('load'));
      assert(calls.join() === 'replacement,tail', 'replacement retains order and native removal');
      reader.onload = null;
      reader.onload = () => calls.push('readded');
      calls.length = 0; reader.dispatchEvent(new Event('load'));
      assert(calls.join() === 'tail,readded', 'readding follows later listeners');
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn file_reader_borrowed_abort_dispatches_on_the_foreign_reader() {
    let mut vm = new_cross_realm_file_reader_test_vm("https://file-reader-cross-realm-abort.test/");
    assert_eq!(vm.eval(r#"(() => {
      const assert = (ok, name) => {if (!ok) throw Error(name);};
      const calls = [];
      const record = label => function(event) {
        calls.push([label, this === reader, event.target === reader,
          event.currentTarget === reader, reader.readyState === FileReader.DONE,
          Reflect.get(FileReader.prototype, 'result', reader) === null,
          Reflect.get(FileReader.prototype, 'error', reader) === null].join(':'));
      };
      reader.addEventListener('abort', record('abort'));
      reader.onabort = record('abort-handler');
      EventTarget.prototype.addEventListener.call(reader, 'loadend', record('loadend'));
      reader.onloadend = record('loadend-handler');
      const expected = ['abort', 'abort-handler', 'loadend', 'loadend-handler']
        .map(label => label + ':true:true:true:true:true:true').join();
      for (const abort of [() => reader.abort(),
          () => FileReader.prototype.abort.call(reader),
          () => foreign.FileReader.prototype.abort.call(reader)]) {
        FileReader.prototype.readAsText.call(reader, new Blob(['test']));
        assert(reader.readyState === FileReader.LOADING, 'borrowed readAsText starts reading');
        calls.length = 0;
        abort();
        assert(calls.join() === expected, 'abort dispatch: ' + calls.join());
        assert(reader.readyState === FileReader.DONE && Reflect.get(FileReader.prototype, 'readyState', reader) === FileReader.DONE,
          'shared aborted state');
        abort();
        assert(calls.join() === expected, 'second abort does not dispatch');
      }
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn file_reader_inherited_event_target_methods_share_listener_registry() {
    let mut vm =
        new_cross_realm_file_reader_test_vm("https://file-reader-cross-realm-dispatch.test/");
    assert_eq!(vm.eval(r#"(() => {
      const assert = (ok, name) => {if (!ok) throw Error(name);};
      const calls = [];
      const listener = function(event) {
        calls.push([this === reader, event.target === reader, event.currentTarget === reader].join(':'));
        event.preventDefault();
      };
      for (const callee of [window, foreign]) {
        const prototype = callee.EventTarget.prototype;
        for (const name of ['addEventListener', 'removeEventListener', 'dispatchEvent']) {
          assert(!Object.hasOwn(callee.FileReader.prototype, name) &&
            callee.FileReader.prototype[name] === prototype[name], name + '/inherited');
        }
        prototype.addEventListener.call(reader, 'custom', listener);
        reader.addEventListener('custom', listener);
        calls.length = 0;
        const event = new callee.Event('custom', {cancelable: true});
        assert(prototype.dispatchEvent.call(reader, event) === false, 'canceled borrowed dispatch');
        assert(calls.join() === 'true:true:true', 'shared listener identity and duplicate suppression');
        assert(event.target === reader && event.currentTarget === null && event.defaultPrevented,
          'event target and dispatch cleanup');
        prototype.removeEventListener.call(reader, 'custom', listener);
        calls.length = 0;
        assert(reader.dispatchEvent(new Event('custom')) === true && calls.length === 0,
          'inherited removal updates reader');
        reader.addEventListener('custom', listener);
        assert(reader.dispatchEvent(new Event('custom', {cancelable: true})) === false,
          'inherited dispatchEvent');
        assert(calls.join() === 'true:true:true', 'direct dispatch reaches reader listener');
        reader.removeEventListener('custom', listener);
        let traps = 0;
        const author = new Proxy(reader, {
          get() {traps++; throw 42;}, getPrototypeOf() {traps++; throw 42;}
        });
        const revoked = Proxy.revocable(reader, {}); revoked.revoke();
        for (const receiver of [{}, Object.create(reader), author, revoked.proxy]) {
          for (const [method, args] of [
              ['addEventListener', ['custom', listener]],
              ['removeEventListener', ['custom', listener]],
              ['dispatchEvent', [new Event('custom')]]]) {
            let error; try {prototype[method].call(receiver, ...args);} catch (caught) {error = caught;}
            assert(error && Object.getPrototypeOf(error) === callee.TypeError.prototype && traps === 0,
              method + '/receiver');
          }
        }
      }
      return true;
    })()"#).unwrap(), "true");
}

#[test]
fn file_reader_abort_observes_listener_changes_before_loadend() {
    let mut vm = new_cross_realm_file_reader_test_vm("https://file-reader-next-listener.test/");
    let result = vm
        .eval(
            r#"(() => {
        const calls = [];
        const readAndCancel = () => {
            reader.readAsText(new Blob(['a']));
            FileReader.prototype.abort.call(reader);
        };
        readAndCancel();
        reader.onabort = () => {
            calls.push('abort');
            reader.addEventListener('loadend', event => {
                calls.push(event instanceof foreign.ProgressEvent && event.target === reader
                    ? event.type : 'wrong event');
            }, {once: true, capture: true});
        };
        readAndCancel();
        reader.onabort = null;
        readAndCancel();
        return calls.join();
    })()"#,
        )
        .unwrap();
    assert_eq!(result, "abort,loadend");
}
