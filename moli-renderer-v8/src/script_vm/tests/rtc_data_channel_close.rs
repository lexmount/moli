use super::*;

#[tokio::test(flavor = "current_thread")]
async fn rtc_data_channel_close_states_events_brands_realms_and_native_registries() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for url in [
        "https://channel-close.test/",
        "http://channel-close.test/",
        "data:text/html,<body>",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(url, &loader);
        vm.eval("document.body.innerHTML='<iframe></iframe>'")
            .unwrap();
        vm.eval(include_str!(
            "../../../tests/fixtures/rtc-data-channel-close.js"
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(globalThis.__uiEventResults?.complete)",
            "true",
            "data channel close fixture must finish through native Page tasks",
        )
        .await;
        assert_eq!(
            vm.eval("JSON.stringify(__uiEventResults.checks.filter(row=>!row.passed))")
                .unwrap(),
            "[]",
            "{url}"
        );
        assert_eq!(vm.eval("__uiEventResults.total===68 && new Set(__uiEventResults.checks.map(row=>row.name)).size===68").unwrap(), "true");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn rtc_data_channel_close_borrowed_members_keep_connection_and_channel_identity() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm = new_storage_page_task_executor_test_vm_with_loader(
        "https://channel-close.test/proxy",
        &loader,
    );
    vm.eval("globalThis.pc=new RTCPeerConnection();globalThis.channel=pc.createDataChannel('native');globalThis.trace=[];globalThis.nativeTraps=0;globalThis.nativeTrap=()=>{nativeTraps++;throw Error('native Proxy trap')};").unwrap();
    assert_eq!(vm.eval(r#"(()=>{
      EventTarget.prototype.addEventListener.call(channel,'close',e=>{if(!e.isTrusted)throw Error('trust');trace.push('close')});
      const onclose=Object.getOwnPropertyDescriptor(RTCDataChannel.prototype,'onclose');const handler=()=>trace.push('handler');
      onclose.set.call(channel,handler);if(onclose.get.call(channel)!==handler)throw Error('native handler');
      RTCDataChannel.prototype.close.call(channel);RTCDataChannel.prototype.close.call(channel);
      if(channel.readyState!=='closing'||nativeTraps!==0)throw Error('native closing');
      let conversions=0,error;try{RTCDataChannel.prototype.close.call(new Proxy(channel,{get:nativeTrap,getPrototypeOf:nativeTrap}),{toString(){conversions++;return 'x'}})}catch(e){error=e}
      if(!(error instanceof TypeError)||conversions!==0||nativeTraps!==0)throw Error('author Proxy');return true;
    })()"#).unwrap(), "true");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "trace.join('|')",
        "close|handler",
        "native Proxy channel must close exactly once",
    )
    .await;
    assert_eq!(vm.eval(r#"(()=>{
      if(channel.readyState!=='closed'||nativeTraps!==0)throw Error('native completion');
      const pending=RTCPeerConnection.prototype.createDataChannel.call(pc,'pending');pending.onclose=()=>trace.push('unexpected');pending.close();
      RTCPeerConnection.prototype.close.call(pc);RTCPeerConnection.prototype.close.call(pc);
      if(pending.readyState!=='closed'||pc.signalingState!=='closed'||nativeTraps!==0)throw Error('native PC close');
      RTCPeerConnection.prototype.getStats.call(pc).then(()=>trace.push('stats'));return true;
    })()"#).unwrap(), "true");
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "trace.join('|')",
        "close|handler|stats",
        "PC close must suppress its pending native channel task",
    )
    .await;
}
