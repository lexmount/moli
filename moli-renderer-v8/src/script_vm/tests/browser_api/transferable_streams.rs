#[path = "transferable_streams/split30_stream_deserialization_feedback.rs"]
mod split30_stream_deserialization_feedback;

#[path = "transferable_streams/split30_stream_port_chunk_serialization.rs"]
mod split30_stream_port_chunk_serialization;

use super::*;

#[test]
fn writable_stream_initialization_preserves_author_exceptions() {
    let mut vm = new_storage_test_vm("https://writable-controller.test/");
    let result = vm.eval(r#"
        (() => {
          const original = Object.getOwnPropertyDescriptor(globalThis, "AbortController");
          const sentinel = {};
          const results = [];
          try {
            for (const descriptor of [
              { get() { throw sentinel; } },
              { value: class { constructor() { throw sentinel; } } },
              { value: class { get signal() { throw sentinel; } } },
              { value: class { get signal() { throw undefined; } } },
              { value: null },
              { value: class {} }
            ]) {
              Object.defineProperty(globalThis, "AbortController", { ...descriptor, configurable: true });
              try {
                new WritableStream({ start() { results.push("started"); } });
                results.push("returned");
              } catch (error) {
                results.push(error === sentinel ? "sentinel" : error === undefined ? "undefined" : error.name);
              }
            }
          } finally {
            Object.defineProperty(globalThis, "AbortController", original);
          }
          results.push(new WritableStream().locked);
          return results.join(",");
        })()
    "#).unwrap();
    assert_eq!(
        result,
        "sentinel,sentinel,sentinel,undefined,TypeError,TypeError,false"
    );
}

#[test]
fn interrupted_stream_materialization_discards_the_entire_batch() {
    use crate::structured_clone::{
        WireTransfer, WireTransfers, deserialize_from_wire, deserialize_message_event_from_wire,
        serialize_for_wire_for_runtime_with_transfers,
    };

    fn stop_during_controller_setup(
        scope: &mut v8::PinScope<'_, '_>,
        _args: v8::FunctionCallbackArguments<'_>,
        _rv: v8::ReturnValue<'_, v8::Value>,
    ) {
        moli_v8_util::js::install_termination_check(scope.get_current_context(), |_| true);
    }

    for message_event in [false, true] {
        for (kind, mid_batch) in [
            ("ReadableStream", false),
            ("WritableStream", false),
            ("TransformStream", false),
            ("WritableStream", true),
            ("TransformStream", true),
        ] {
            let mut vm = new_storage_test_vm("https://interrupted-transfer.test/");
            let registry = vm._context_host.borrow().message_port_registry();
            let before = registry.endpoint_count();
            vm.eval(&format!(
                "globalThis.batch = [new ReadableStream(), new {kind}()]; 'ready'"
            ))
            .unwrap();
            vm.with_default_context_scope_for_test(|scope, _| {
                let context = scope.get_current_context();
                let value = context
                    .global(scope)
                    .get(scope, crate::util::v8str(scope, "batch").into())
                    .unwrap();
                let batch = v8::Local::<v8::Array>::try_from(value).unwrap();
                let readable =
                    v8::Local::<v8::Object>::try_from(batch.get_index(scope, 0).unwrap()).unwrap();
                let endpoint =
                    v8::Local::<v8::Object>::try_from(batch.get_index(scope, 1).unwrap()).unwrap();
                let transfer = match kind {
                    "ReadableStream" => WireTransfer::ReadableStream(endpoint),
                    "WritableStream" => WireTransfer::WritableStream(endpoint),
                    _ => WireTransfer::TransformStream(endpoint),
                };
                let transfers = WireTransfers {
                    entries: &[WireTransfer::ReadableStream(readable), transfer],
                };
                let payload =
                    serialize_for_wire_for_runtime_with_transfers(scope, value, &transfers)
                        .unwrap();
                assert!(registry.endpoint_count() > before);
                // The owner still wants this turn stopped, even when an inner
                // V8 handler has already cleared the terminating bit.
                if mid_batch {
                    // The readable endpoint must already be installed before
                    // the next endpoint's controller stops the owner.
                    let stop = v8::Function::new(scope, stop_during_controller_setup).unwrap();
                    let key = crate::util::v8str(scope, "AbortController");
                    assert_eq!(
                        context.global(scope).set(scope, key.into(), stop.into()),
                        Some(true)
                    );
                } else {
                    moli_v8_util::js::install_termination_check(context, |_| true);
                }
                v8::tc_scope!(let scope, scope);
                if message_event {
                    assert!(matches!(
                        deserialize_message_event_from_wire(scope, &payload),
                        Err(moli_v8_util::js::JsFailure::Terminated)
                    ));
                } else {
                    assert!(matches!(
                        deserialize_from_wire(scope, &payload),
                        Err(moli_v8_util::js::JsFailure::Terminated)
                    ));
                }
                assert!(moli_v8_util::js::is_stopping(scope));
                assert!(!scope.has_caught());
                moli_v8_util::js::install_termination_check(context, |_| false);
                Ok(())
            })
            .unwrap();
            assert_eq!(registry.endpoint_count(), before, "{kind}");
            assert_eq!(vm.eval("String(6 * 7)").unwrap(), "42");
        }
    }
}

async fn assert_transferred_wasm_stream_chunks(kind: &str) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-wasm-chunks.test/",
        &loader,
    );
    let registry = vm._context_host.borrow().message_port_registry();
    vm.eval(&format!("globalThis.transferKind = {kind:?};"))
        .expect("stream kind");
    vm.eval(
        r#"
globalThis.wasmTransferResult = null;
globalThis.wasmSinkClosed = false;
globalThis.wasmSinkValues = [];
globalThis.wasmSinkFirstModule = null;
globalThis.wasmSinkDistinctModules = false;
const wasmBytes = [
  0,97,115,109,1,0,0,0,
  1,5,1,96,0,1,127,
  3,2,1,0,
  7,10,1,6,97,110,115,119,101,114,0,0,
  10,6,1,4,0,65,42,11
];
const frame = document.createElement('iframe');
addEventListener('message', event => {
  if (event.source !== frame.contentWindow) return;
  if (event.data.kind === 'ready') {
    let stream;
    if (transferKind === 'readable') {
      const module = new WebAssembly.Module(new Uint8Array(wasmBytes));
      stream = new ReadableStream({start(controller) {
        controller.enqueue(module);
        controller.enqueue(37);
        controller.enqueue(module);
        controller.close();
      }});
    } else {
      stream = new WritableStream({
        write(value) {
          if (typeof value === 'number') {
            wasmSinkValues.push(value);
          } else {
            if (wasmSinkFirstModule === null) wasmSinkFirstModule = value;
            else wasmSinkDistinctModules = value !== wasmSinkFirstModule;
            wasmSinkValues.push([
              value instanceof WebAssembly.Module,
              value instanceof frame.contentWindow.WebAssembly.Module,
              new WebAssembly.Instance(value).exports.answer()
            ]);
          }
        },
        close() {wasmSinkClosed = true;}
      });
    }
    frame.contentWindow.postMessage({kind: transferKind, stream}, '*', [stream]);
  } else if (event.data.kind === 'result') {
    wasmTransferResult = event.data.result;
  }
});
frame.srcdoc = `<!doctype html><script>
  onmessage = async event => {
    const report = result => parent.postMessage({kind: 'result', result}, '*');
    try {
      if (event.data.kind === 'readable') {
        const reader = event.data.stream.getReader();
        const first = await reader.read();
        const middle = await reader.read();
        const last = await reader.read();
        const end = await reader.read();
        report({
          status: 'closed',
          values: [
            [first.value instanceof WebAssembly.Module,
             new WebAssembly.Instance(first.value).exports.answer()],
            middle.value,
            [last.value instanceof WebAssembly.Module,
             new WebAssembly.Instance(last.value).exports.answer()]
          ],
          distinct: first.value !== last.value,
          done: end.done
        });
      } else {
        const module = new WebAssembly.Module(new Uint8Array(${JSON.stringify(wasmBytes)}));
        const writer = event.data.stream.getWriter();
        await writer.write(module);
        await writer.write(37);
        await writer.write(module);
        await writer.close();
        report({status: 'closed'});
      }
    } catch (error) {
      report({status: error.name});
    }
  };
  parent.postMessage({kind: 'ready'}, '*');
<\/script>`;
(document.body || document.documentElement || document).appendChild(frame);
"#,
    )
    .expect("transfer a native stream to another realm");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(wasmTransferResult !== null && (wasmTransferResult.status !== 'closed' || transferKind === 'readable' || wasmSinkClosed))",
        "true",
        "Wasm stream chunks and close must settle",
    )
    .await;
    let (expression, expected) = if kind == "readable" {
        (
            "JSON.stringify(wasmTransferResult)",
            r#"{"status":"closed","values":[[true,42],37,[true,42]],"distinct":true,"done":true}"#,
        )
    } else {
        (
            "JSON.stringify([wasmTransferResult, wasmSinkValues, wasmSinkDistinctModules, wasmSinkClosed])",
            r#"[{"status":"closed"},[[false,true,42],37,[false,true,42]],true,true]"#,
        )
    };
    assert_eq!(vm.eval(expression).unwrap(), expected, "{kind}");
    for _ in 0..32 {
        if registry.endpoint_count() == 0
            && vm
                ._context_host
                .borrow()
                .message_port_execution_context_owners_for_test()
                .is_empty()
        {
            break;
        }
        vm.run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("release completed stream transfer endpoints");
    }
    assert_eq!(registry.endpoint_count(), 0, "{kind}: native endpoint leak");
    assert!(
        vm._context_host
            .borrow()
            .message_port_execution_context_owners_for_test()
            .is_empty(),
        "{kind}: native wrapper leak"
    );
}

#[tokio::test]
async fn transferred_readable_stream_preserves_wasm_chunks_and_close() {
    assert_transferred_wasm_stream_chunks("readable").await;
}

#[tokio::test]
async fn transferred_writable_stream_preserves_wasm_chunks_and_close() {
    assert_transferred_wasm_stream_chunks("writable").await;
}

async fn assert_transferred_stream_deserialization_feedback(kind: &str) {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-deserialization-feedback.test/",
        &loader,
    );
    let registry = vm._context_host.borrow().message_port_registry();
    vm.eval(&format!("globalThis.transferKind = {kind:?}"))
        .expect("transfer kind");
    vm.eval(
        r#"
globalThis.transferSourceStops = 0;
globalThis.transferSourceError = null;
globalThis.transferReceiverError = null;
globalThis.transferSinkWrites = 0;
const frame = document.createElement('iframe');
frame.setAttribute('sandbox', 'allow-scripts');
addEventListener('message', event => {
  if (event.source !== frame.contentWindow) return;
  if (event.data.kind === 'ready') {
    const stop = error => {
      transferSourceStops++;
      transferSourceError = {name: error.name, realm: error instanceof DOMException};
    };
    const stream = transferKind === 'readable'
      ? new ReadableStream({
          start(controller) {
            controller.enqueue(new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0])));
          },
          cancel: stop
        })
      : new WritableStream({write() {transferSinkWrites++;}, abort: stop});
    frame.contentWindow.postMessage({kind: transferKind, stream}, '*', [stream]);
  } else if (event.data.kind === 'result') {
    transferReceiverError = event.data.error;
  }
});
frame.srcdoc = `<!doctype html><script>
  onmessage = event => {
    const report = error => parent.postMessage({kind: 'result', error: {
      name: error.name, realm: error instanceof DOMException
    }}, '*');
    if (event.data.kind === 'readable') {
      event.data.stream.getReader().read().then(
        () => report({name: 'unexpected read fulfillment'}), report
      );
    } else {
      const writer = event.data.stream.getWriter();
      writer.closed.then(() => report({name: 'unexpected writer close'}), report);
      writer.write(new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0]))).catch(() => {});
    }
  };
  parent.postMessage({kind: 'ready'}, '*');
<\/script>`;
(document.body || document.documentElement || document).appendChild(frame);
"#,
    )
    .expect("queue a sandboxed cross-origin stream recipient");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "JSON.stringify([transferSourceStops, transferSourceError, transferReceiverError, transferSinkWrites])",
        r#"[1,{"name":"DataCloneError","realm":true},{"name":"DataCloneError","realm":true},0]"#,
        "stream deserialization failure must settle both native realms",
    )
    .await;
    for _ in 0..32 {
        if registry.endpoint_count() == 0
            && vm
                ._context_host
                .borrow()
                .message_port_execution_context_owners_for_test()
                .is_empty()
        {
            break;
        }
        vm.run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("release failed stream transfer endpoints");
    }
    assert_eq!(registry.endpoint_count(), 0, "{kind}: native endpoint leak");
    assert!(
        vm._context_host
            .borrow()
            .message_port_execution_context_owners_for_test()
            .is_empty(),
        "{kind}: native wrapper leak"
    );
}

#[tokio::test]
async fn transferred_readable_stream_deserialization_failure_cancels_the_source() {
    assert_transferred_stream_deserialization_feedback("readable").await;
}

#[tokio::test]
async fn transferred_writable_stream_deserialization_failure_rejects_the_remote_writer() {
    assert_transferred_stream_deserialization_feedback("writable").await;
}

#[tokio::test]
async fn canceled_port_messages_release_nested_transfers_and_private_stream_wrappers() {
    for mode in ["callback", "before-start", "serialize", "nested"] {
        let loader =
            ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(
            "https://canceled-port-transfers.test/",
            &loader,
        );
        let registry = vm._context_host.borrow().message_port_registry();
        vm.eval(&format!("globalThis.cancellationMode = {mode:?}"))
            .unwrap();
        let result = vm
            .eval(
                r#"
globalThis.canceledMessages = [];
globalThis.orphanCloseEvents = 0;
const channel = new MessageChannel();
const orphan = new MessageChannel();
const readable = new ReadableStream();
const writable = new WritableStream();
const transform = new TransformStream();
orphan.port2.onclose = () => { orphanCloseEvents++; orphan.port2.close(); };
channel.port2.onclose = () => channel.port2.close();
orphan.port2.start(); channel.port2.start();
channel.port1.onmessage = event => {
  canceledMessages.push(event.data);
  channel.port1.close();
};
channel.port2.postMessage(1);
const payload = {port: orphan.port1, readable, writable, transform};
const transfers = [orphan.port1, readable, writable, transform];
if (cancellationMode === 'nested') {
  const nested = new MessageChannel();
  nested.port2.onclose = () => nested.port2.close();
  nested.port2.start();
  nested.port2.postMessage(payload, transfers);
  channel.port2.postMessage(nested.port1, [nested.port1]);
} else {
  if (cancellationMode === 'serialize') {
    Object.defineProperty(payload, 'closeReceiver', {enumerable: true, get() {
      channel.port1.close(); return 0;
    }});
  }
  channel.port2.postMessage(payload, transfers);
  if (cancellationMode === 'before-start') channel.port1.close();
}
JSON.stringify([readable.locked, writable.locked, transform.readable.locked,
  transform.writable.locked]);
"#,
            )
            .expect("queue native transfer capabilities");
        assert_eq!(result, "[true,true,true,true]", "{mode}");
        for _ in 0..32 {
            if registry.endpoint_count() == 0
                && vm
                    ._context_host
                    .borrow()
                    .message_port_execution_context_owners_for_test()
                    .is_empty()
            {
                break;
            }
            vm.run_one_oldest_ready_page_task_executor_turn(&loader)
                .await
                .expect("dispose canceled transfer work");
        }
        let expected_messages = if matches!(mode, "callback" | "nested") {
            "[1]"
        } else {
            "[]"
        };
        assert_eq!(
            vm.eval("JSON.stringify(canceledMessages)").unwrap(),
            expected_messages,
            "{mode}"
        );
        assert_eq!(vm.eval("String(orphanCloseEvents)").unwrap(), "1", "{mode}");
        assert_eq!(
            registry.endpoint_count(),
            0,
            "{mode} leaked native endpoints"
        );
        assert!(
            vm._context_host
                .borrow()
                .message_port_execution_context_owners_for_test()
                .is_empty(),
            "{mode} leaked MessagePort wrappers"
        );
    }
}

#[test]
fn failed_message_serialization_does_not_transfer_readable_stream() {
    let mut vm = new_storage_test_vm("https://stream-transfer-failure.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const stream = new ReadableStream({
    start(controller) {
      controller.enqueue("still-readable");
      controller.close();
    }
  });
  let errorName = "no-throw";
  try {
    postMessage({stream, uncloneable: () => {}}, "*", [stream]);
  } catch (error) {
    errorName = error.name;
  }
  const lockedAfterFailure = stream.locked;
  let readerAcquired = false;
  try {
    stream.getReader();
    readerAcquired = true;
  } catch (_) {}
  return `${errorName}:${lockedAfterFailure}:${readerAcquired}`;
})()
"#,
        )
        .expect("failed ReadableStream transfer should evaluate");

    assert_eq!(result, "DataCloneError:false:true");
}

#[test]
fn rejected_window_message_preparations_release_private_stream_channels() {
    for phase in ["origin", "buffer", "port", "payload"] {
        let mut vm = new_storage_test_vm("https://stream-message-prepare.test/");
        vm.eval(
            r#"
const channel = new MessageChannel();
const neuteredPort = channel.port2;
const movedPort = structuredClone(neuteredPort, {transfer: [neuteredPort]});
movedPort.close(); channel.port1.close();
"#,
        )
        .expect("detached transfer port should be prepared");
        let registry = vm._context_host.borrow().message_port_registry();
        let previous_endpoints = registry.endpoint_count();
        vm.eval(&format!("globalThis.failurePhase = {phase:?}"))
            .expect("failure phase should bind");
        let result = vm.eval(r#"
(() => {
  const readable = new ReadableStream();
  const writable = new WritableStream();
  const transform = new TransformStream();
  const buffer = new ArrayBuffer(8);
  const transfers = [readable, writable, transform];
  if (failurePhase === 'buffer') transfers.push(buffer);
  if (failurePhase === 'port') transfers.push(neuteredPort);
  const payload = {get value() {
    if (failurePhase === 'buffer') structuredClone(buffer, {transfer: [buffer]});
    return failurePhase === 'payload' ? () => {} : 7;
  }};
  let error = null;
  try { postMessage(payload, failurePhase === 'origin' ? 'not a URL' : '*', transfers); }
  catch (caught) { error = caught.name; }
  return [error, readable.locked, writable.locked, transform.readable.locked, transform.writable.locked].join(':');
})()
"#).expect("rejected stream message preparation should evaluate");
        let expected = match phase {
            "origin" => "SyntaxError:true:true:true:true",
            "payload" => "DataCloneError:false:false:false:false",
            _ => "DataCloneError:true:true:true:true",
        };
        assert_eq!(result, expected, "{phase}");
        assert_eq!(
            registry.endpoint_count(),
            previous_endpoints,
            "{phase} leaked private stream-transfer channels"
        );
    }
}

#[test]
fn transfer_list_transfers_readable_stream_absent_from_message_data() {
    let mut vm = new_storage_test_vm("https://stream-transfer-list.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const stream = new ReadableStream();
  postMessage({}, "*", [stream]);
  return String(stream.locked);
})()
"#,
        )
        .expect("unused ReadableStream transfer should evaluate");

    assert_eq!(result, "true");
}

#[tokio::test]
async fn transferred_streams_absent_from_message_data_release_unclaimed_channels() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-transfer-unclaimed.test/",
        &loader,
    );
    let registry = vm._context_host.borrow().message_port_registry();
    assert_eq!(registry.endpoint_count(), 0);

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__unclaimedStreamTransferDelivered = false;
  addEventListener("message", () => {
    __unclaimedStreamTransferDelivered = true;
  }, {once: true});
  const readable = new ReadableStream();
  const writable = new WritableStream();
  const transform = new TransformStream();
  postMessage({}, "*", [readable, writable, transform]);
  return [
    readable.locked,
    writable.locked,
    transform.readable.locked,
    transform.writable.locked,
  ].join(":");
})()
"#,
        )
        .expect("unclaimed ReadableStream transfer should evaluate");

    assert_eq!(result, "true:true:true:true");
    assert_eq!(registry.endpoint_count(), 8);
    for _ in 0..20 {
        let delivered = vm
            .eval("String(__unclaimedStreamTransferDelivered)")
            .expect("unclaimed transfer delivery state should evaluate");
        if delivered == "true" && registry.endpoint_count() == 0 {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("unclaimed transfer cleanup should advance page tasks");
    }
    assert_eq!(
        vm.eval("String(__unclaimedStreamTransferDelivered)")
            .expect("unclaimed transfer delivery should evaluate"),
        "true"
    );
    assert_eq!(registry.endpoint_count(), 0);
}

#[test]
fn writable_and_transform_streams_require_transfer_and_reject_locked_endpoints_atomically() {
    let mut vm = new_storage_test_vm("https://stream-transfer-admission.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const names = [];
  for (const stream of [new WritableStream(), new TransformStream()]) {
    try {
      postMessage({stream}, "*");
      names.push("no-throw");
    } catch (error) {
      names.push(error.name);
    }
  }

  const writable = new WritableStream();
  writable.getWriter();
  try {
    postMessage(writable, "*", [writable]);
    names.push("unlocked-writable");
  } catch (error) {
    names.push(error.name);
  }

  const transform = new TransformStream();
  transform.writable.getWriter();
  try {
    postMessage(transform, "*", [transform]);
    names.push("unlocked-transform");
  } catch (error) {
    names.push(error.name);
  }
  names.push(String(transform.readable.locked));
  return names.join(":");
})()
"#,
        )
        .expect("stream transfer admission checks should evaluate");

    assert_eq!(
        result,
        "DataCloneError:DataCloneError:DataCloneError:DataCloneError:false"
    );
}

#[tokio::test]
async fn transferred_writable_stream_forwards_writes_and_close_with_backpressure() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://writable-stream-transfer.test/",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__transferredWritableResult = "pending";
  const events = [];
  const original = new WritableStream({
    write(chunk) { events.push(`write:${chunk}`); },
    close() {
      events.push("close");
      __transferredWritableResult = events.join(",");
    }
  });
  addEventListener("message", async event => {
    try {
      const writer = event.data.getWriter();
      await writer.write("a");
      await writer.write("b");
      await writer.close();
    } catch (error) {
      __transferredWritableResult = `error:${error.name}:${error.message}`;
    }
  }, {once: true});
  postMessage(original, "*", [original]);
  return String(original.locked);
})()
"#,
        )
        .expect("transferred WritableStream setup should evaluate");

    assert_eq!(result, "true");
    for _ in 0..100 {
        if vm
            .eval("__transferredWritableResult")
            .expect("transferred writable result should evaluate")
            != "pending"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should advance transferred writable messages");
    }
    assert_eq!(
        vm.eval("__transferredWritableResult")
            .expect("transferred writable result should evaluate"),
        "write:a,write:b,close"
    );
}

#[tokio::test]
async fn transferred_transform_stream_materializes_both_remote_endpoints() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://transform-stream-transfer.test/",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__transferredTransformResult = "pending";
  const original = new TransformStream({
    transform(chunk, controller) { controller.enqueue(chunk.toUpperCase()); }
  });
  addEventListener("message", async event => {
    try {
      const reader = event.data.readable.getReader();
      const writer = event.data.writable.getWriter();
      const write = writer.write("hello");
      const first = await reader.read();
      const close = writer.close();
      const second = await reader.read();
      await Promise.all([write, close]);
      __transferredTransformResult = `${first.value}:${first.done}:${second.done}`;
    } catch (error) {
      __transferredTransformResult = `error:${error.name}:${error.message}`;
    }
  }, {once: true});
  postMessage(original, "*", [original]);
  return `${original.readable.locked}:${original.writable.locked}`;
})()
"#,
        )
        .expect("transferred TransformStream setup should evaluate");

    assert_eq!(result, "true:true");
    for _ in 0..150 {
        if vm
            .eval("__transferredTransformResult")
            .expect("transferred transform result should evaluate")
            != "pending"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should advance transferred transform messages");
    }
    assert_eq!(
        vm.eval("__transferredTransformResult")
            .expect("transferred transform result should evaluate"),
        "HELLO:false:true"
    );
}

#[test]
fn later_transfer_failure_does_not_roll_back_committed_readable_stream() {
    let mut vm = new_storage_test_vm("https://stream-transfer-partial.test/");

    let result = vm
        .eval(
            r#"
(() => {
  const first = new ReadableStream();
  const alreadyLocked = new ReadableStream();
  alreadyLocked.getReader();
  let errorName = "no-throw";
  try {
    postMessage({}, "*", [first, alreadyLocked]);
  } catch (error) {
    errorName = error.name;
  }
  return `${errorName}:${first.locked}:${alreadyLocked.locked}`;
})()
"#,
        )
        .expect("partially committed ReadableStream transfer should evaluate");

    assert_eq!(result, "DataCloneError:true:true");
}

#[tokio::test]
async fn transferred_readable_stream_ids_follow_transfer_list_order() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-transfer-order.test/",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__orderedStreamResult = "pending";
  const first = new ReadableStream({
    start(controller) {
      controller.enqueue("first");
      controller.close();
    }
  });
  const second = new ReadableStream({
    start(controller) {
      controller.enqueue("second");
      controller.close();
    }
  });
  addEventListener("message", async event => {
    const firstResult = await event.data.first.getReader().read();
    const secondResult = await event.data.second.getReader().read();
    __orderedStreamResult = `${firstResult.value}:${secondResult.value}`;
  }, {once: true});
  postMessage({second, first}, "*", [first, second]);
  return `${first.locked}:${second.locked}`;
})()
"#,
        )
        .expect("ordered ReadableStream transfer should evaluate");

    assert_eq!(result, "true:true");
    for _ in 0..20 {
        if vm
            .eval("__orderedStreamResult")
            .expect("ordered ReadableStream result should evaluate")
            != "pending"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should deliver ordered ReadableStreams");
    }
    assert_eq!(
        vm.eval("__orderedStreamResult")
            .expect("ordered ReadableStream result should evaluate"),
        "first:second"
    );
}

#[tokio::test]
async fn window_post_message_preserves_message_event_ports_with_readable_stream_transfer() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-port-transfer.test/",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__streamPortTransferResult = "pending";
  const channel = new MessageChannel();
  const stream = new ReadableStream();
  postMessage({stream, port: channel.port2}, "*", [stream, channel.port2]);
  addEventListener("message", event => {
    __streamPortTransferResult = JSON.stringify({
      ports: event.ports.length,
      dataPort: event.data.port instanceof MessagePort,
      samePort: event.data.port === event.ports[0],
      stream: event.data.stream instanceof ReadableStream
    });
  }, {once: true});
  return `${stream.locked}:${channel.port2.postMessage === undefined}`;
})()
"#,
        )
        .expect("combined ReadableStream and MessagePort transfer should evaluate");

    assert_eq!(result, "true:false");
    for _ in 0..20 {
        if vm
            .eval("__streamPortTransferResult")
            .expect("combined transfer result should evaluate")
            != "pending"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should deliver combined transfer");
    }
    assert_eq!(
        vm.eval("__streamPortTransferResult")
            .expect("combined transfer result should evaluate"),
        r#"{"ports":1,"dataPort":true,"samePort":true,"stream":true}"#
    );
}

#[tokio::test]
async fn window_post_message_transferred_readable_stream_forwards_later_chunks() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-transfer.test/path",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__transferredStreamResult = "pending";
  let controller;
  const original = new ReadableStream({
    start(value) {
      controller = value;
    }
  });
  addEventListener("message", async event => {
    try {
      const reader = event.data.getReader();
      const chunks = [];
      for (;;) {
        const {value, done} = await reader.read();
        if (done) {
          break;
        }
        chunks.push(value);
      }
      __transferredStreamResult = chunks.join(",");
    } catch (error) {
      __transferredStreamResult = "error:" + error.name + ":" + error.message;
    }
  }, {once: true});
  postMessage(original, "*", [original]);
  for (let index = 0; index < 10; index += 1) {
    controller.enqueue(index);
  }
  controller.close();
  return String(original.locked);
})()
"#,
        )
        .expect("transferred ReadableStream setup should evaluate");

    assert_eq!(result, "true");
    for _ in 0..100 {
        if vm
            .eval("__transferredStreamResult")
            .expect("transferred ReadableStream result should evaluate")
            != "pending"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should advance transferred ReadableStream messages");
    }
    assert_eq!(
        vm.eval("__transferredStreamResult")
            .expect("transferred ReadableStream result should evaluate"),
        "0,1,2,3,4,5,6,7,8,9"
    );
}

#[tokio::test]
async fn retransferred_readable_stream_preserves_each_transfer_channel() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-retransfer.test/path",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__retransferredStreamResult = "pending";
  let controller;
  const original = new ReadableStream({
    start(value) {
      controller = value;
    }
  });
  let transferCount = 0;
  addEventListener("message", event => {
    if (transferCount++ === 0) {
      postMessage(event.data, "*", [event.data]);
      return;
    }
    event.data.getReader().read().then(
      ({value, done}) => {
        __retransferredStreamResult = `value:${value}:${done}`;
      },
      error => {
        __retransferredStreamResult = `error:${error.name}:${error.message}`;
      }
    );
  });
  postMessage(original, "*", [original]);
  controller.enqueue("through-two-channels");
  return String(original.locked);
})()
"#,
        )
        .expect("retransferred ReadableStream setup should evaluate");

    assert_eq!(result, "true");
    for _ in 0..100 {
        if vm
            .eval("__retransferredStreamResult")
            .expect("retransferred ReadableStream result should evaluate")
            != "pending"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should advance both ReadableStream transfer channels");
    }
    assert_eq!(
        vm.eval("__retransferredStreamResult")
            .expect("retransferred ReadableStream result should evaluate"),
        "value:through-two-channels:false"
    );
}

#[tokio::test]
async fn terminating_echo_worker_does_not_error_retransferred_readable_stream() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-worker-termination.test/path",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__terminatedWorkerStreamResult = "pending";
  (async () => {
    const worker = new Worker(
      "data:text/javascript,onmessage%20%3D%20event%20%3D%3E%20postMessage(event.data%2C%20%5Bevent.data%5D)%3B"
    );
    let controller;
    const original = new ReadableStream({
      start(value) {
        controller = value;
      }
    });
    const transferred = await new Promise((resolve, reject) => {
      worker.onmessage = event => resolve(event.data);
      worker.onerror = event => reject(new Error(event.message));
      worker.postMessage(original, [original]);
    });
    const reader = transferred.getReader();
    const reads = [];
    for (let value = 0; value < 50; ++value) {
      await new Promise(resolve => setTimeout(resolve, 0));
      controller.enqueue(value);
      reads.push(reader.read().then(result => {
        if (result.done || result.value !== value) {
          throw new Error(`unexpected read ${value}`);
        }
      }));
    }

    worker.terminate();
    for (let value = 50; value < 60; ++value) {
      controller.enqueue(value);
      reads.push(reader.read().then(
        () => { throw new Error("post-termination read resolved"); },
        error => { throw error; }
      ));
      await new Promise(resolve => setTimeout(resolve, 0));
    }

    Promise.all(reads).catch(error => {
      __terminatedWorkerStreamResult = `error:${error.name}:${error.message}`;
    });
    for (let turn = 0; turn < 4; ++turn) {
      await new Promise(resolve => setTimeout(resolve, 0));
    }
    if (__terminatedWorkerStreamResult === "pending") {
      __terminatedWorkerStreamResult = "pass";
    }
  })().catch(error => {
    __terminatedWorkerStreamResult = `error:${error.name}:${error.message}`;
  });
  return "started";
})()
"#,
        )
        .expect("worker termination stream setup should evaluate");

    assert_eq!(result, "started");
    for _ in 0..1_000 {
        if vm
            .eval("__terminatedWorkerStreamResult")
            .expect("worker termination stream result should evaluate")
            != "pending"
        {
            break;
        }
        let ran = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should advance worker and stream tasks");
        if !ran && let Some(deadline) = vm.next_timeout_deadline() {
            // Nested timers can be clamped to 4ms. This fixture only runs ready
            // tasks, so wait for the native deadline instead of spinning.
            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
        }
    }
    assert_eq!(
        vm.eval("__terminatedWorkerStreamResult")
            .expect("worker termination stream result should evaluate"),
        "pass"
    );
}

#[tokio::test]
async fn window_post_message_transferred_readable_stream_serializes_chunks_on_demand() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-transfer-lazy.test/path",
        &loader,
    );

    let result = vm
        .eval(
            r#"
(() => {
  globalThis.__transferredStreamReady = false;
  globalThis.__transferredStreamSerializationCount = 0;
  globalThis.__transferredStreamReadResult = "pending";
  let controller;
  const original = new ReadableStream({
    start(value) {
      controller = value;
    }
  });
  addEventListener("message", event => {
    globalThis.__transferredStreamReader = event.data.getReader();
    __transferredStreamReady = true;
  }, {once: true});
  postMessage(original, "*", [original]);
  globalThis.__enqueueTransferredStreamChunk = () => {
    controller.enqueue({
      get getter() {
        __transferredStreamSerializationCount += 1;
        return "chunk";
      }
    });
  };
  return String(original.locked);
})()
"#,
        )
        .expect("transferred ReadableStream lazy serialization setup should evaluate");

    assert_eq!(result, "true");
    for _ in 0..20 {
        if vm
            .eval("String(__transferredStreamReady)")
            .expect("transferred ReadableStream readiness should evaluate")
            == "true"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should deliver transferred ReadableStream");
    }
    assert_eq!(
        vm.eval("String(__transferredStreamReady)")
            .expect("transferred ReadableStream readiness should evaluate"),
        "true"
    );
    assert_eq!(
        vm.eval("__enqueueTransferredStreamChunk(); String(__transferredStreamSerializationCount)")
            .expect("transferred ReadableStream chunk should enqueue"),
        "0"
    );
    for _ in 0..10 {
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should flush without reading transferred chunk");
    }
    assert_eq!(
        vm.eval("String(__transferredStreamSerializationCount)")
            .expect("transferred ReadableStream serialization count should evaluate"),
        "0"
    );

    vm.eval(
        r#"
__transferredStreamReader.read().then(
  result => { __transferredStreamReadResult = result.value.getter; },
  error => { __transferredStreamReadResult = "error:" + error.name; }
)
"#,
    )
    .expect("transferred ReadableStream read should start");
    for _ in 0..20 {
        if vm
            .eval("__transferredStreamReadResult")
            .expect("transferred ReadableStream read result should evaluate")
            != "pending"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should deliver transferred ReadableStream chunk");
    }
    assert_eq!(
        vm.eval("__transferredStreamReadResult")
            .expect("transferred ReadableStream read result should evaluate"),
        "chunk"
    );
    assert_eq!(
        vm.eval("String(__transferredStreamSerializationCount)")
            .expect("transferred ReadableStream serialization count should evaluate"),
        "1"
    );
}

#[tokio::test]
async fn transferred_readable_stream_cancel_rejects_uncloneable_reason() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-cancel-reason.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__transferredCancelResult = "pending";
  globalThis.__originalCancelReason = "pending";
  const original = new ReadableStream({
    cancel(reason) {
      __originalCancelReason = `${reason.name}:${reason instanceof DOMException}`;
    }
  });
  addEventListener("message", event => {
    event.data.cancel(Symbol("uncloneable")).then(
      () => { __transferredCancelResult = "resolved"; },
      error => {
        __transferredCancelResult = `${error.name}:${error instanceof DOMException}`;
      }
    );
  }, {once: true});
  postMessage(original, "*", [original]);
})()
"#,
    )
    .expect("transferred ReadableStream cancel setup should evaluate");

    for _ in 0..20 {
        let result = vm
            .eval("`${__transferredCancelResult}|${__originalCancelReason}`")
            .expect("transferred ReadableStream cancel state should evaluate");
        if result != "pending|pending" && !result.ends_with("|pending") {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should deliver transferred stream cancel messages");
    }
    assert_eq!(
        vm.eval("`${__transferredCancelResult}|${__originalCancelReason}`")
            .expect("transferred ReadableStream cancel result should evaluate"),
        "DataCloneError:true|DataCloneError:true"
    );
}

#[tokio::test]
async fn transferred_readable_stream_propagates_source_error() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-source-error.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__transferredSourceErrorResult = "pending";
  let controller;
  const original = new ReadableStream({
    start(value) {
      controller = value;
    }
  });
  addEventListener("message", event => {
    event.data.getReader().read().then(
      () => { __transferredSourceErrorResult = "resolved"; },
      reason => { __transferredSourceErrorResult = `rejected:${reason}`; }
    );
  }, {once: true});
  postMessage(original, "*", [original]);
  controller.error("source-boom");
})()
"#,
    )
    .expect("transferred ReadableStream source error setup should evaluate");

    for _ in 0..30 {
        if vm
            .eval("__transferredSourceErrorResult")
            .expect("transferred source error state should evaluate")
            != "pending"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should deliver transferred source error");
    }
    assert_eq!(
        vm.eval("__transferredSourceErrorResult")
            .expect("transferred source error result should evaluate"),
        "rejected:source-boom"
    );
}

#[tokio::test]
async fn transferred_readable_stream_forwards_cloneable_cancel_reason_once() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-cancel-forward.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__transferredCancelForwardResult = "pending";
  globalThis.__originalCancelCount = 0;
  globalThis.__originalCancelCode = "pending";
  const original = new ReadableStream({
    cancel(reason) {
      __originalCancelCount += 1;
      __originalCancelCode = reason.code;
    }
  });
  addEventListener("message", event => {
    event.data.cancel({code: "stop"}).then(
      () => { __transferredCancelForwardResult = "resolved"; },
      error => { __transferredCancelForwardResult = `rejected:${error.name}`; }
    );
  }, {once: true});
  postMessage(original, "*", [original]);
})()
"#,
    )
    .expect("transferred ReadableStream cancel forwarding setup should evaluate");

    for _ in 0..30 {
        let current = vm
            .eval(
                "`${__transferredCancelForwardResult}|${__originalCancelCount}|${__originalCancelCode}`",
            )
            .expect("transferred cancel forwarding state should evaluate");
        if current == "resolved|1|stop" {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should deliver transferred cancel reason");
    }
    assert_eq!(
        vm.eval(
            "`${__transferredCancelForwardResult}|${__originalCancelCount}|${__originalCancelCode}`",
        )
        .expect("transferred cancel forwarding result should evaluate"),
        "resolved|1|stop"
    );
}

#[tokio::test]
async fn transferred_readable_stream_chunk_clone_failure_errors_receiver() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).expect("loader");
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://stream-chunk-clone-error.test/",
        &loader,
    );

    vm.eval(
        r#"
(() => {
  globalThis.__transferredChunkCloneResult = "pending";
  const original = new ReadableStream({
    start(controller) {
      controller.enqueue(Symbol("uncloneable"));
    }
  });
  addEventListener("message", event => {
    event.data.getReader().read().then(
      () => { __transferredChunkCloneResult = "resolved"; },
      error => {
        __transferredChunkCloneResult = `${error.name}:${error instanceof DOMException}`;
      }
    );
  }, {once: true});
  postMessage(original, "*", [original]);
})()
"#,
    )
    .expect("transferred ReadableStream chunk clone error setup should evaluate");

    for _ in 0..30 {
        if vm
            .eval("__transferredChunkCloneResult")
            .expect("transferred chunk clone state should evaluate")
            != "pending"
        {
            break;
        }
        let _ = vm
            .run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .expect("wait driver should deliver transferred chunk clone error");
    }
    assert_eq!(
        vm.eval("__transferredChunkCloneResult")
            .expect("transferred chunk clone result should evaluate"),
        "DataCloneError:true"
    );
}

mod cancellation;
