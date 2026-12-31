use super::*;

#[test]
fn writable_stream_operations_keep_state_and_errors_in_their_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://writable-receivers.test/");
    vm.eval(
        r#"
document.body.innerHTML = '<iframe></iframe>';
globalThis.stream = new WritableStream();
globalThis.closing = new WritableStream();
globalThis.aborting = new WritableStream();
"#,
    )
    .unwrap();
    vm.eval(r#"
      globalThis.receiverResult = 'pending';
      (async () => {
        const assert = (ok, name) => {if (!ok) throw Error(name)};
        const other = document.querySelector('iframe').contentWindow;
        let traps = 0;
        const author = new Proxy(stream, {get(){traps++;throw 42}, getPrototypeOf(){traps++;throw 42}});
        const revoked = Proxy.revocable(stream, {}); revoked.revoke();
        for (const realm of [window, other]) {
          const p = realm.WritableStream.prototype;
          const locked = Object.getOwnPropertyDescriptor(p, 'locked').get;
          const writer = p.getWriter.call(stream);
          assert(locked.call(stream) && stream.locked, 'writer locks its stream');
          writer.releaseLock();
          assert(!locked.call(stream), 'released lock reaches native target');
          const nativeWriter = new realm.WritableStreamDefaultWriter(stream);
          assert(locked.call(stream) && stream.locked, 'constructor locks native target');
          nativeWriter.releaseLock();
          assert(!locked.call(stream), 'constructed writer releases native target');
          for (const receiver of [{}, Object.create(stream), author, revoked.proxy]) {
            let constructorError;
            try { new realm.WritableStreamDefaultWriter(receiver); } catch (error) { constructorError = error; }
            assert(constructorError && Object.getPrototypeOf(constructorError) === realm.TypeError.prototype, 'constructor interface conversion uses callee TypeError');
            for (const fn of [p.getWriter, locked]) {
              let error;try {fn.call(receiver)} catch(caught) {error=caught}
              assert(error && Object.getPrototypeOf(error)===realm.TypeError.prototype, 'synchronous callee TypeError');
            }
            for (const fn of [p.abort, p.close]) {
              const promise=fn.call(receiver);
              assert(Object.getPrototypeOf(promise)===realm.Promise.prototype, 'callee rejection Promise');
              let error;try {await promise} catch(caught) {error=caught}
              assert(error && Object.getPrototypeOf(error)===realm.TypeError.prototype, 'asynchronous callee TypeError');
            }
          }
        }
        await other.WritableStream.prototype.close.call(closing);
        await other.WritableStream.prototype.abort.call(aborting, {reason:true});
        assert(!closing.locked && !aborting.locked && traps===0, 'native operations and no author traps');
        receiverResult='ok';
      })().catch(error => {receiverResult=String(error)});
    "#).unwrap();
    assert_eq!(vm.eval("receiverResult").unwrap(), "ok");
}

#[test]
fn registered_writers_observe_backpressure_and_release_only_their_own_lock() {
    let mut vm = new_storage_html_test_vm("https://bindings.test/");
    vm.eval(
        r###"
        const sink = new WritableStream({}, {highWaterMark:3});
        const writer = sink.getWriter();
        globalThis.writerView = new Proxy(writer, {});
    "###,
    )
    .unwrap();
    register_test_web_api_proxies(&mut vm, &["writerView"]);
    let result = vm.eval(r###"(() => {
        if (writerView.ready !== writer.ready || writerView.closed !== writer.closed) return 'promises';
        if (writerView.desiredSize !== 3) return 'desiredSize';
        writerView.write('chunk').catch(() => {});
        if (writer.desiredSize !== 2 || writerView.desiredSize !== 2) return 'pressure';
        writer.closed.catch(() => {});
        writerView.releaseLock();
        if (sink.locked) return 'release';
        const next = sink.getWriter();
        next.closed.catch(() => {});
        writerView.releaseLock();
        if (!sink.locked) return 'replacement';
        try { void writerView.desiredSize; return 'size'; } catch (e) { if (!(e instanceof TypeError)) throw e; }
        next.releaseLock();
        return 'ok';
    })()"###).unwrap();
    assert_eq!(result, "ok");
}
