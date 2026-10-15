use super::*;

#[test]
fn native_canvas_shadows_preserve_unclipped_sources_and_ordered_compositing() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-shadows.test/");
    vm.eval("document.body.innerHTML='<iframe></iframe>';globalThis.shadowRealms=[globalThis,document.querySelector('iframe').contentWindow];").unwrap();
    vm.eval(&format!(
        "const probe={};globalThis.shadowChecks=[];for(let owner=0;owner<2;owner++)for(let callee=0;callee<2;callee++)for(const kind of ['element','offscreen'])shadowChecks.push(...probe(shadowRealms[owner],shadowRealms[callee],kind,owner+'-'+callee+'-'+kind));",
        include_str!("canvas_shadows.js")
    )).unwrap();
    assert_eq!(vm.eval("shadowChecks.length").unwrap(), "200");
    assert_eq!(
        vm.eval("JSON.stringify(shadowChecks.filter(row=>!row.passed))")
            .unwrap(),
        "[]"
    );
}

#[test]
fn borrowed_canvas_compositing_uses_native_state_without_public_lookups() {
    let mut vm = new_storage_page_task_executor_test_vm("https://canvas-compositing.test/");
    vm.eval("globalThis.context=new OffscreenCanvas(4,4).getContext('2d');context.fillStyle='red';context.fillRect(0,0,4,4);").unwrap();
    assert_eq!(vm.eval(r#"(() => {
        const prototype=OffscreenCanvasRenderingContext2D.prototype;
        Object.getOwnPropertyDescriptor(prototype,'globalCompositeOperation').set.call(context,'copy');
        Object.getOwnPropertyDescriptor(prototype,'globalAlpha').set.call(context,0);
        Object.defineProperty(context,'globalCompositeOperation',{get(){throw Error('public operator getter');}});
        prototype.strokeRect.call(context,0,0,2,2);
        return Array.from(context.getImageData(3,3,1,1).data).join()==='0,0,0,0';
    })()"#).unwrap(),"true");
}
