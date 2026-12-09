use super::*;

#[tokio::test(flavor = "current_thread")]
async fn cache_put_waits_for_a_writer_before_reading_the_body() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://cache-admission.test/",
        &loader,
    );
    vm.exec(
        r#"
        globalThis.controllers = [];
        globalThis.result = "pending";
        (async () => {
          const cache = await caches.open("admission");
          const puts = [];
          for (let i = 0; i < 33; ++i) {
            const body = new ReadableStream({
              pull(controller) { controllers.push(controller); }
            }, {highWaterMark: 0});
            const response = new Response(body);
            puts.push(cache.put("/entry-" + i, response));
            if (!response.bodyUsed || !body.locked) throw new Error("body was not reserved");
          }
          await Promise.all(puts);
          globalThis.result = String((await cache.keys()).length);
        })().catch(error => globalThis.result = String(error));
    "#,
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(controllers.length)",
        "32",
        "cache-admission-saturated",
    )
    .await;
    vm.exec("controllers[0].close()", None).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(controllers.length)",
        "33",
        "cache-admission-released",
    )
    .await;
    vm.exec(
        "for (const controller of controllers.slice(1)) controller.close()",
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "result",
        "33",
        "cache-admission-complete",
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cache_put_preserves_stream_errors_without_stringifying_author_reasons() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://cache-error.test/", &loader);
    vm.exec(r#"globalThis.result='pending';
      (async()=>{
        const cache=await caches.open('stream-errors');let reads=0;
        const reason={toString(){reads++;throw 42;}};
        const errored=new ReadableStream({start(controller){controller.error(reason);}});
        let immediate;try{await cache.put('/immediate',new Response(errored));}catch(error){immediate=error;}
        let controller;const pending=new ReadableStream({start(value){controller=value;}});
        const put=cache.put('/pending',new Response(pending));controller.error(reason);
        let asynchronous;try{await put;}catch(error){asynchronous=error;}
        return immediate===reason&&asynchronous===reason&&reads===0&&(await cache.keys()).length===0;
      })().then(value=>result=String(value),error=>result='error:'+error);
    "#,None).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "result",
        "true",
        "cache-put-stream-error-identity",
    )
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn cache_put_snapshots_offset_views_across_native_write_fragments() {
    let loader = static_http_loader(std::iter::empty::<String>());
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://cache-snapshot.test/", &loader);
    vm.exec(
        r#"
        globalThis.result = "pending";
        (async () => {
          const cache = await caches.open("snapshot");
          const prefix = new Uint8Array(7).fill(97);
          const large = new Uint8Array(3 * 256 * 1024 + 19);
          const view = large.subarray(1, large.length - 2);
          view.fill(98);
          let reads = 0;
          const body = new ReadableStream({
            pull(controller) {
              if (reads++ === 0) {
                controller.enqueue(prefix);
                return;
              }
              controller.enqueue(view);
              view.fill(0);
              controller.close();
            }
          }, {highWaterMark: 0});
          await cache.put("/entry", new Response(body));
          const bytes = new Uint8Array(await (await cache.match("/entry")).arrayBuffer());
          return bytes.length === prefix.length + view.length &&
            bytes.every((byte, i) => byte === (i < prefix.length ? 97 : 98));
        })().then(value => result = String(value), error => result = String(error));
        "#,
        None,
    )
    .unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "result",
        "true",
        "cache-put-native-snapshot-fragments",
    )
    .await;
}
