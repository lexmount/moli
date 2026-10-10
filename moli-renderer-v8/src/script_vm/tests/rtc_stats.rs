use super::*;

#[tokio::test(flavor = "current_thread")]
async fn rtc_stats_native_reports_maplike_conversion_and_realms() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    for url in [
        "https://stats.test/",
        "http://stats.test/",
        "data:text/html,<body>",
    ] {
        let mut vm = new_storage_page_task_executor_test_vm_with_loader(url, &loader);
        vm.eval("document.body.innerHTML='<iframe></iframe>'")
            .unwrap();
        vm.eval(include_str!("../../../tests/fixtures/rtc-stats.js"))
            .unwrap();
        advance_page_task_executor_until_eval_equals(
            &mut vm,
            &loader,
            "String(globalThis.__uiEventResults?.complete)",
            "true",
            "statistics fixture must finish through the selected Page dispatcher",
        )
        .await;
        assert_eq!(
            vm.eval("JSON.stringify(__uiEventResults.checks.filter(row=>!row.passed))")
                .unwrap(),
            "[]",
            "{url}"
        );
        assert_eq!(vm.eval("__uiEventResults.total===71 && new Set(__uiEventResults.checks.map(row=>row.name)).size===71").unwrap(), "true");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn rtc_stats_borrowed_members_preserve_track_and_report_identity() {
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    let mut vm =
        new_storage_page_task_executor_test_vm_with_loader("https://stats.test/proxy", &loader);
    vm.eval("globalThis.pc=new RTCPeerConnection();globalThis.t=pc.addTransceiver('audio');globalThis.sender=t.sender;globalThis.receiver=t.receiver;globalThis.track=receiver.track").unwrap();
    vm.eval(r#"globalThis.done=false;globalThis.failure=null;
      (async()=>{
        const report=await RTCPeerConnection.prototype.getStats.call(pc);globalThis.report=report;
        if(!(report instanceof RTCStatsReport))throw Error('PC report');
        for(const value of [await RTCPeerConnection.prototype.getStats.call(pc,track),await RTCRtpSender.prototype.getStats.call(sender),await RTCRtpReceiver.prototype.getStats.call(receiver)])
          if(value.size!==0)throw Error('RTP selection');
      })().then(()=>done=true,e=>{failure=String(e);done=true});'queued'"#).unwrap();
    advance_page_task_executor_until_eval_equals(
        &mut vm,
        &loader,
        "String(done)",
        "true",
        "native stats promises",
    )
    .await;
    assert_eq!(vm.eval("failure===null").unwrap(), "true");
    assert_eq!(vm.eval(r#"(()=>{
      const stats=[...report.values()][0],id=stats.id;
      if(report.size!==1||RTCStatsReport.prototype.get.call(report,id)!==stats||!RTCStatsReport.prototype.has.call(report,id))throw Error('borrowed report methods');
      let count=0;report.forEach((v,k,owner)=>{if(owner!==report||v!==stats||k!==id)throw Error('proxy owner');count++});
      if(count!==1||[...report][0][1]!==stats)throw Error('proxy iteration');
      let conversions=0,error;
      try{RTCStatsReport.prototype.get.call(new Proxy(report,{}),{toString(){conversions++;return id}})}catch(e){error=e}
      if(!(error instanceof TypeError)||conversions!==0)throw Error('author proxy brand');
      pc.close();return true;
    })()"#).unwrap(), "true");
}
