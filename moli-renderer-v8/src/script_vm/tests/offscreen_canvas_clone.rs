use super::*;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "current_thread")]
async fn offscreen_canvas_transfer_preserves_native_state_and_receiving_realms() {
    let mut vm = new_storage_page_task_executor_test_vm("https://offscreen-transfer.test/");
    let loader = ResourceRequestClient::new(&moli_fetch::FetchConfig::default()).unwrap();
    vm.eval("document.body.innerHTML='<iframe id=child></iframe>'")
        .unwrap();
    vm.eval(&format!(
        r#"(async()=>{{
        const probe={},realms=[globalThis,document.getElementById('child').contentWindow],rows=[];
        for(let owner=0;owner<2;owner++)for(let callee=0;callee<2;callee++)
            rows.push(...await probe(realms[owner],realms[callee],owner+'-'+callee));
        globalThis.__offscreenTransfers=rows;
    }})().catch(error=>globalThis.__offscreenTransfers=String(error));"#,
        include_str!("offscreen_canvas_clone.js")
    ))
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while vm.eval("typeof __offscreenTransfers").unwrap() == "undefined" {
        vm.run_one_oldest_ready_page_task_executor_turn(&loader)
            .await
            .unwrap();
        assert!(
            Instant::now() < deadline,
            "OffscreenCanvas transfer contract timed out"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(
        vm.eval("Array.isArray(__offscreenTransfers)").unwrap(),
        "true",
        "{}",
        vm.eval("JSON.stringify(__offscreenTransfers)").unwrap()
    );
    assert_eq!(vm.eval("__offscreenTransfers.length").unwrap(), "216");
    assert_eq!(
        vm.eval("JSON.stringify(__offscreenTransfers.filter(row=>!row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn offscreen_canvas_transfer_preserves_alias_identity_and_rejects_duplicates() {
    let mut vm = new_storage_page_task_executor_test_vm("https://offscreen-transfer.test/");
    vm.eval("globalThis.canvas=new OffscreenCanvas(3,2)")
        .unwrap();
    assert_eq!(
        vm.eval(
            r#"(() => {
        const width = Object.getOwnPropertyDescriptor(OffscreenCanvas.prototype, 'width');
        const height = Object.getOwnPropertyDescriptor(OffscreenCanvas.prototype, 'height');
        if(width.get.call(canvas)!==3||height.get.call(canvas)!==2)return false;
        width.set.call(canvas,4);height.set.call(canvas,5);
        return canvas.width===4&&canvas.height===5;
    })()"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(vm.eval(r#"(() => {
        {
            const list=[canvas,canvas];
            let reads=0,error;
            try{structuredClone({get value(){reads++;}},{transfer:list});}catch(caught){error=caught;}
            if(!(error instanceof DOMException)||error.name!=='DataCloneError'||reads!==0)return false;
        }
        const copy=structuredClone({canvas,alias:canvas},{transfer:[canvas]});
        return copy.canvas===copy.alias&&copy.canvas instanceof OffscreenCanvas&&copy.canvas.width===4&&copy.canvas.height===5&&canvas.width===0&&canvas.height===0;
    })()"#).unwrap(), "true");
    assert_eq!(vm.eval(r#"(() => {
        const get=OffscreenCanvas.prototype.getContext;
        try{get.call(canvas,'2d');}catch(error){return error instanceof DOMException&&error.name==='InvalidStateError';}
        return false;
    })()"#).unwrap(), "true");
}
