use super::*;

#[tokio::test(flavor = "current_thread")]
async fn rtp_transceivers_native_graph_conversion_preferences_and_lifecycle() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for url in [
        "https://rtp.test/",
        "http://rtp.test/",
        "data:text/html,<body>",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(url, &loader);
        vm.eval("document.body.innerHTML='<iframe></iframe>'")
            .unwrap();
        vm.eval(include_str!("../../../tests/fixtures/rtp-transceivers.js"))
            .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(globalThis.__uiEventResults?.complete)",
            "true",
            "RTP fixture must settle through the production selected Page task dispatcher",
        )
        .await;
        assert_eq!(vm.eval("__uiEventResults.complete").unwrap(), "true");
        assert_eq!(
            vm.eval("JSON.stringify(__uiEventResults.checks.filter(row=>!row.passed))")
                .unwrap(),
            "[]",
            "{url}"
        );
        assert_eq!(vm.eval("__uiEventResults.total===100 && new Set(__uiEventResults.checks.map(row=>row.name)).size===100").unwrap(), "true");
    }
}

#[test]
fn rtp_transceivers_accept_borrowed_members_and_reject_author_wrappers() {
    let mut vm = new_storage_page_task_executor_test_vm("https://rtp-native-proxy.test/");
    vm.eval("globalThis.pc=new RTCPeerConnection();globalThis.transceiver=pc.addTransceiver('audio');globalThis.sender=transceiver.sender;globalThis.receiver=transceiver.receiver;globalThis.track=receiver.track").unwrap();
    assert_eq!(vm.eval(r#"(() => {
      if(pc.getTransceivers()[0]!==transceiver||sender.track!==null||receiver.track!==track)return false;
      if(pc.onnegotiationneeded!==null)return false;
      const handler=()=>{};pc.onnegotiationneeded=handler;if(pc.onnegotiationneeded!==handler)return false;
      pc.onnegotiationneeded=42;if(pc.onnegotiationneeded!==null)return false;
      const descriptor=Object.getOwnPropertyDescriptor(RTCPeerConnection.prototype,'onnegotiationneeded');
      try{descriptor.set.call(new Proxy(pc,{}),handler);return false;}catch(error){if(!(error instanceof TypeError))return false;}
      transceiver.direction='sendonly';transceiver.setCodecPreferences(RTCRtpSender.getCapabilities('audio').codecs);
      if(transceiver.direction!=='sendonly'||pc.addTransceiver(track).sender.track!==track)return false;
      let reads=0;try{RTCRtpTransceiver.prototype.setCodecPreferences.call(new Proxy(transceiver,{}),{[Symbol.iterator](){reads++;return [][Symbol.iterator]();}});return false;}catch(error){if(!(error instanceof TypeError)||reads!==0)return false;}
      transceiver.stop();if(transceiver.direction!=='stopped')return false;pc.close();return true;
    })()"#).unwrap(), "true");
}
