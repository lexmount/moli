use super::*;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "current_thread")]
async fn message_port_transfer_checks_live_state_after_serialization_across_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://port-transfer.test/");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!(
        r#"(async()=>{{
        const probe={},realms=[globalThis,document.getElementById('child').contentWindow],rows=[];
        for(let owner=0;owner<2;owner++)for(let callee=0;callee<2;callee++)
            rows.push(...await probe(realms[owner],realms[callee],owner+'-'+callee));
        globalThis.__portTransfers=rows;
    }})().catch(error=>globalThis.__portTransfers=String(error));"#,
        include_str!("message_port_transfer.js")
    ))
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while vm.eval("typeof __portTransfers").unwrap() == "undefined" {
        vm.run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .unwrap();
        assert!(
            Instant::now() < deadline,
            "MessagePort transfer contract timed out"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(
        vm.eval("Array.isArray(__portTransfers)").unwrap(),
        "true",
        "{}",
        vm.eval("JSON.stringify(__portTransfers)").unwrap()
    );
    assert_eq!(vm.eval("__portTransfers.length").unwrap(), "160");
    assert_eq!(
        vm.eval("JSON.stringify(__portTransfers.filter(row=>!row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn message_port_transfer_rejects_duplicate_entries_before_reading_payloads() {
    let mut vm = new_storage_page_task_executor_test_vm("https://port-transfer.test/");
    vm.eval("globalThis.channel=new MessageChannel();globalThis.original=channel.port1")
        .unwrap();
    vm.eval("channel.port2.onmessage=event=>globalThis.__nativePortMessage=event.data;MessagePort.prototype.postMessage.call(original, 'before transfer');").unwrap();
    assert_eq!(
        vm.eval_after_selected_page_tasks("__nativePortMessage")
            .unwrap(),
        "before transfer"
    );
    assert_eq!(vm.eval(r#"(() => {
        const proxy = new Proxy(original, {});
        for (const list of [[original, original], [original, proxy], [proxy, original]]) {
            let reads=0,error;
            try{structuredClone({get value(){reads++;}},{transfer:list});}catch(caught){error=caught;}
            if(!(error instanceof DOMException)||error.name!=='DataCloneError'||reads!==0)return false;
        }
        Object.setPrototypeOf(original, null);
        const copy=structuredClone({port:original},{transfer:[original]});
        MessagePort.prototype.close.call(original);
        let error;try{structuredClone(1,{transfer:[original]});}catch(caught){error=caught;}
        copy.port.close();channel.port2.close();
        return copy.port instanceof MessagePort&&error instanceof DOMException&&error.name==='DataCloneError';
    })()"#).unwrap(),"true");
}
