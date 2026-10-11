use super::*;

#[tokio::test(flavor = "current_thread")]
async fn rtc_sctp_transports_associate_native_snapshots_brands_realms_rollback_and_close() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for url in [
        "https://sctp.test/",
        "http://sctp.test/",
        "data:text/html,<body>",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(url, &loader);
        vm.eval("document.body.innerHTML='<iframe></iframe>'")
            .unwrap();
        vm.eval(include_str!(
            "../../../tests/fixtures/rtc-sctp-transports.js"
        ))
        .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(globalThis.__uiEventResults?.complete)",
            "true",
            "SCTP fixture must finish through the selected Page dispatcher",
        )
        .await;
        assert_eq!(
            vm.eval("JSON.stringify(__uiEventResults.checks.filter(row=>!row.passed))")
                .unwrap(),
            "[]",
            "{url}"
        );
        assert_eq!(vm.eval("__uiEventResults.total===35 && __uiEventResults.passed===35 && new Set(__uiEventResults.checks.map(row=>row.name)).size===35").unwrap(), "true");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn rtc_sctp_transports_borrowed_members_keep_identity_without_author_traps() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://sctp.test/proxy", &loader);
    vm.eval("globalThis.pc=new RTCPeerConnection();pc.createDataChannel('data');globalThis.ready=false;pc.setLocalDescription().then(()=>{globalThis.sctp=pc.sctp;globalThis.ready=true;});globalThis.traps=0;globalThis.trap=()=>{traps++;throw Error('native Proxy trap')};").unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(ready)",
        "true",
        "associate SCTP",
    )
    .await;
    assert_eq!(vm.eval(r#"(() => {
      const pcGetter=Object.getOwnPropertyDescriptor(RTCPeerConnection.prototype,'sctp').get;
      if(pcGetter.call(pc)!==sctp)throw Error('native PC association');
      for(const key of ['transport','state','maxMessageSize','maxChannels','onstatechange']){
        const d=Object.getOwnPropertyDescriptor(RTCSctpTransport.prototype,key);
        if(d.get.call(sctp)!==sctp[key])throw Error('native getter '+key);
        if(d.set){const fn=()=>{};d.set.call(sctp,fn);if(d.get.call(sctp)!==fn)throw Error('native handler');d.set.call(sctp,null);}
        let error;try{d.get.call(new Proxy(sctp,{get:trap,getPrototypeOf:trap}))}catch(e){error=e}
        if(!(error instanceof TypeError))throw Error('author Proxy '+key);
      }
      let count=0;EventTarget.prototype.addEventListener.call(sctp,'statechange',()=>count++);
      RTCPeerConnection.prototype.close.call(pc);
      return count===1&&sctp.state==='closed'&&traps===0;
    })()"#).unwrap(), "true");
}
