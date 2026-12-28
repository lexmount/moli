use super::*;

#[test]
fn unused_factory_documents_release_the_native_shell_and_js_facade() {
    let mut vm = detached_vm();
    vm.eval("globalThis.probes=[]; void document.implementation")
        .unwrap();
    let live = |vm: &ScriptVm| vm._context_host.borrow().dom_host().dom().nodes().len();
    let before = live(&vm);
    vm.eval(
        r#"(() => {
        for(let i=0;i<32;i++) {
            const d=document.implementation.createHTMLDocument("sample");
            const n=d.createElement("div");
            if (i%2) d.body.appendChild(n);
            d.marker={i};
            probes.push(new WeakRef(d),new WeakRef(n),new WeakRef(d.marker));
        }
    })()"#,
    )
    .unwrap();
    assert!(live(&vm) > before);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("probes.filter(ref=>ref.deref()!==undefined).length")
            .unwrap(),
        "0"
    );
    assert_eq!(live(&vm), before);
}

#[test]
fn inert_descendants_preserve_document_identity_across_gc_and_adoption() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const d=document.implementation.createHTMLDocument("sample");
        d.marker=13;
        globalThis.held=d.createElement("i");
        held.marker=17;
        const peer=d.body.appendChild(d.createElement("span"));
        peer.marker=21;
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(vm.eval(r#"(() => {
        const d=held.ownerDocument;
        d.body.appendChild(held);
        const checks=[d.defaultView===null,d.marker,d.title,d.body.firstChild.marker,d.body.lastChild===held];
        document.adoptNode(held);
        return checks.concat(held.marker,held.ownerDocument===document).join();
    })()"#).unwrap(),"true,13,sample,21,true,17,true");
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("held.marker===17 && held.ownerDocument===document")
            .unwrap(),
        "true"
    );
}

#[test]
fn inert_list_range_and_template_keep_their_nodes_available() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const d=document.implementation.createHTMLDocument("held");
        d.marker=29;
        const e=d.body.appendChild(d.createElement("b"));
        e.marker=31;
        globalThis.list=d.body.children;
        globalThis.range=d.createRange();
        range.selectNode(e);
        globalThis.template=d.createElement("template");
        const inner=template.content.appendChild(d.createElement("i"));
        inner.marker=35;
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"[
        list.length,list[0].marker,list[0].ownerDocument.marker,
        range.startContainer.firstChild===list[0],
        template.ownerDocument===list[0].ownerDocument,
        template.content.firstChild.marker,
        template.content.firstChild.ownerDocument===template.content.ownerDocument
    ].join()"#
        )
        .unwrap(),
        "1,31,29,true,true,35,true"
    );
}
