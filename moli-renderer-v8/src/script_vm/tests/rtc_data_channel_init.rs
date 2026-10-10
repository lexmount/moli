use super::*;

#[tokio::test(flavor = "current_thread")]
async fn rtc_data_channel_init_conversion_attributes_and_realms() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for url in [
        "https://channels.test/",
        "http://channels.test/",
        "data:text/html,<body>",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(url, &loader);
        vm.eval("document.body.innerHTML='<iframe></iframe>'")
            .unwrap();
        vm.eval(include_str!(
            "../../../tests/fixtures/rtc-data-channel-init.js"
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(globalThis.__uiEventResults?.complete)",
            "true",
            "channel initialization fixture must finish through the Page dispatcher",
        )
        .await;
        assert_eq!(
            vm.eval("JSON.stringify(__uiEventResults.checks.filter(row=>!row.passed))")
                .unwrap(),
            "[]",
            "{url}"
        );
        assert_eq!(vm.eval("__uiEventResults.total===52 && new Set(__uiEventResults.checks.map(row=>row.name)).size===52").unwrap(), "true");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn rtc_data_channel_init_borrowed_members_share_pc_and_channel_slots() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://channels.test/proxy", &loader);
    vm.eval("globalThis.pc=new RTCPeerConnection();globalThis.channel=pc.createDataChannel('native',{negotiated:true,id:31,maxRetransmits:8});").unwrap();
    assert_eq!(vm.eval(r#"(()=>{
      if(channel.label!=='native'||channel.id!==31||channel.maxRetransmits!==8)throw Error('proxy slots');
      channel.binaryType='blob';channel.bufferedAmountLowThreshold=39;
      if(channel.binaryType!=='blob'||channel.bufferedAmountLowThreshold!==39)throw Error('proxy mutation');
      let error;try{pc.createDataChannel('duplicate',{negotiated:true,id:31})}catch(e){error=e}
      if(error?.name!=='OperationError')throw Error('proxy PC identity');
      const second=pc.createDataChannel('second',{negotiated:true,id:32});
      if(second.id!==32||second.label!=='second')throw Error('proxy PC creation');
      let conversions=0;try{Reflect.getOwnPropertyDescriptor(RTCDataChannel.prototype,'binaryType').set.call(new Proxy(channel,{}),{toString(){conversions++;return 'blob'}})}catch(e){error=e}
      if(!(error instanceof TypeError)||conversions!==0)throw Error('author proxy conversion');
      channel.close();if(channel.readyState!=='closing')throw Error('proxy close');
      pc.close();if(channel.readyState!=='closed'||second.readyState!=='closed')throw Error('proxy PC close');return true;
    })()"#).unwrap(), "true");
}
