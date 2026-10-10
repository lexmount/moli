use super::*;

#[tokio::test(flavor = "current_thread")]
async fn rtp_sender_parameters_tracks_streams_and_operations_use_native_state() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for url in [
        "https://rtp-sender.test/",
        "http://rtp-sender.test/",
        "data:text/html,<body>",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(url, &loader);
        vm.eval("document.body.innerHTML='<iframe></iframe>'")
            .unwrap();
        vm.eval(include_str!("../../../tests/fixtures/rtp-sender.js"))
            .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(globalThis.__uiEventResults?.complete)",
            "true",
            "sender promises must finish through the production selected Page dispatcher",
        )
        .await;
        assert_eq!(
            vm.eval("JSON.stringify(__uiEventResults.checks.filter(row=>!row.passed))")
                .unwrap(),
            "[]",
            "{url}"
        );
        assert_eq!(vm.eval("__uiEventResults.total===164 && new Set(__uiEventResults.checks.map(row=>row.name)).size===164").unwrap(), "true");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn rtp_sender_borrowed_members_keep_identity_before_argument_conversion() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://rtp-proxy.test/", &loader);
    vm.eval("globalThis.pc=new RTCPeerConnection();globalThis.sender=pc.addTransceiver('audio').sender;globalThis.track=pc.addTransceiver('audio').receiver.track;globalThis.stream=new MediaStream()").unwrap();
    vm.eval(r#"globalThis.nativeProxyDone=false;(async()=>{
      const p=sender.getParameters();p.encodings[0].active=false;await sender.setParameters(p);
      if(sender.getParameters().encodings[0].active)throw Error('native sender update');
      await sender.replaceTrack(track);if(sender.track!==track)throw Error('native track identity');
      sender.setStreams(stream,stream);
      const offer=await pc.createOffer();if(offer.sdp.split('a=msid:'+stream.id+' ').length!==2)throw Error('native stream ID');
      let reads=0;try{await RTCRtpSender.prototype.setParameters.call(new Proxy(sender,{}),{get codecs(){reads++;return [];}});throw Error('author proxy accepted');}catch(e){if(!(e instanceof TypeError)||reads!==0)throw e;}
      pc.close();if(pc.signalingState!=='closed')throw Error('native PC state');nativeProxyDone=true;
    })().catch(e=>globalThis.nativeProxyError=String(e));"#).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(nativeProxyDone||!!globalThis.nativeProxyError)",
        "true",
        "native operations must complete through networking tasks",
    )
    .await;
    assert_eq!(
        vm.eval("String(globalThis.nativeProxyError??'')").unwrap(),
        ""
    );
    assert_eq!(vm.eval("nativeProxyDone").unwrap(), "true");
}
