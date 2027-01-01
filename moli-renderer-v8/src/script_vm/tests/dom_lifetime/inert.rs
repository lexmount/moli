use super::*;

#[test]
fn oilpan_windowless_documents_release_static_content_in_both_worlds() {
    for isolated in [false, true] {
        let mut vm = detached_vm();
        let world = isolated.then(|| vm.create_isolated_world("factory", false).unwrap());
        let run = |vm: &mut ScriptVm, source: &str| match world {
            Some(id) => vm.eval_in_isolated_context(id, source).unwrap(),
            None => vm.eval(source).unwrap(),
        };
        let before = live_nodes(&vm);
        assert_eq!(
            run(
                &mut vm,
                r#"(() => {
                const markup = '<meta charset=utf-8><style>span{color:green}</style>' +
                    '<script type=application/json>{}</script><math><mi>x</mi></math>' +
                    '<span>ok</span>'.repeat(33);
                globalThis.refs = [];
                const parser = new DOMParser();
                for (let i = 0; i < 4; i++) {
                    const d = i % 2 ? document.implementation.createHTMLDocument() :
                        parser.parseFromString(markup, 'text/html');
                    if (i % 2) d.body.innerHTML = markup;
                    const rows = d.querySelectorAll('span');
                    if (rows.length !== 33) return false;
                    d.marker = i;
                    refs.push(new WeakRef(d));
                    if (i === 0) globalThis.saved = d;
                    if (i === 1) globalThis.held = rows[32];
                }
                return true;
            })()"#
            ),
            "true"
        );
        collect_at_boundary(&mut vm);
        assert_eq!(
            run(
                &mut vm,
                r#"
                saved === refs[0].deref() && saved.defaultView === null &&
                saved.querySelector('script').textContent === '{}' &&
                held.ownerDocument === refs[1].deref() && held.ownerDocument.marker === 1 &&
                held.textContent === 'ok' && !refs[2].deref() && !refs[3].deref()
            "#
            ),
            "true",
            "isolated={isolated}"
        );
        run(&mut vm, "saved = held = null");
        collect_at_boundary(&mut vm);
        assert_eq!(run(&mut vm, "refs.every(ref => !ref.deref())"), "true");
        assert_eq!(live_nodes(&vm), before, "isolated={isolated}");
    }
}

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

#[test]
fn detached_static_lists_retain_unread_members_only_while_reachable() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const d = document.implementation.createHTMLDocument("sample");
        d.tag = 11;
        for (let i=0;i<65;i++) {
            const n = d.body.appendChild(d.createElement("span"));
            n.id = "c" + i;
            n.ordinal = i;
        }
        globalThis.one = d.querySelectorAll('#c0');
        globalThis.many = d.querySelectorAll("span");
        globalThis.probes = [d, d.body.firstChild, d.body.lastChild].map(n => new WeakRef(n));
        d.body.replaceChildren();
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"[
        one.length, one[0].ordinal, one.item(0)===one[0], one[0]===many[0],
        one[0].ownerDocument.tag, many.length, many[64].ordinal, many.item(64)===many[64],
        many[64].parentNode===null
    ].join()"#
        )
        .unwrap(),
        "1,0,true,true,11,65,64,true,true"
    );
    vm.eval("many = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("probes.map(r=>!!r.deref()).join()").unwrap(),
        "true,true,false"
    );
    vm.eval("one = null").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("probes.map(r=>!!r.deref()).join()").unwrap(),
        "false,false,false"
    );
}

#[test]
fn adopted_facades_follow_the_new_document_without_pinning_the_old_one() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        const source = document.implementation.createHTMLDocument("source");
        const destination = document.implementation.createHTMLDocument("next");
        destination.tag = 23;
        globalThis.previous = new WeakRef(source);
        globalThis.next = new WeakRef(destination);
        globalThis.held = source.body.appendChild(source.createElement("div"));
        const child = held.appendChild(source.createElement("i"));
        child.marker = 42;
        destination.body.appendChild(held);
    })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"[
        !previous.deref(), held.ownerDocument === next.deref(), held.ownerDocument.tag,
        held.firstChild.marker, held.firstChild.ownerDocument === held.ownerDocument
    ].join()"#
        )
        .unwrap(),
        "true,true,23,42,true"
    );
    vm.eval("document.adoptNode(held); void 0").unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"[
        !next.deref(), held.ownerDocument === document, held.firstChild.ownerDocument === document,
        held.firstChild.marker, held.parentNode === null
    ].join()"#
        )
        .unwrap(),
        "true,true,true,42,true"
    );
}

#[test]
fn adopting_a_factory_tree_accepts_a_second_adoption_during_delivery() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
        globalThis.trace = [];
        customElements.define("x-retarget-while-adopting", class extends HTMLElement {
            adoptedCallback(before, after) {
                trace.push(before.label ?? "page", after.label ?? "page");
                if (after === document && globalThis.destination) {
                    const target = globalThis.destination;
                    globalThis.destination = null;
                    target.adoptNode(this.parentNode);
                    if (typeof gc === "function") gc();
                    trace.push(this.ownerDocument === target, before.label);
                }
            }
        });
        const source = document.implementation.createHTMLDocument("source");
        const next = document.implementation.createHTMLDocument("next");
        source.label = "one";
        next.label = "two";
        globalThis.destination = next;
        globalThis.held = source.body.appendChild(source.createElement("div"));
        held.appendChild(document.createElement("x-retarget-while-adopting"));
        held.firstChild.marker = 42;
        globalThis.destinationRef = new WeakRef(next);
        const result = document.adoptNode(held);
        trace.push(result === held, held.ownerDocument === next);
    })()"#,
    )
    .unwrap();
    assert_eq!(
        vm.eval("trace.join()").unwrap(),
        "page,one,one,page,page,two,true,one,true,true"
    );
    for _ in 0..2 {
        collect_at_boundary(&mut vm);
        assert_eq!(
            vm.eval(
                r#"[
            held.ownerDocument === destinationRef.deref(),
            held.firstChild.ownerDocument === held.ownerDocument,
            held.firstChild.marker, held.ownerDocument.label
        ].join()"#
            )
            .unwrap(),
            "true,true,42,two"
        );
    }
    assert_eq!(
        vm.eval(
            r#"(() => {
        const shadow = held.attachShadow({ mode: "open" });
        try { document.adoptNode(shadow); } catch (e) {
            return [e.name, shadow.host === held, held.ownerDocument.label].join();
        }
    })()"#
        )
        .unwrap(),
        "HierarchyRequestError,true,two"
    );
}

#[test]
fn adoption_rejects_live_and_factory_documents_without_detaching_their_contents() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
        const docs = [document, document.implementation.createHTMLDocument("test")];
        for (const target of docs) {
            for (const source of docs) {
                const root = source.documentElement;
                try {
                    target.adoptNode(source);
                    return "no exception";
                } catch (e) {
                    if (e.name !== "NotSupportedError" || e.code !== 9) return e.name;
                }
                if (source.documentElement !== root || root.ownerDocument !== source)
                    return "changed document";
            }
        }
        return "ok";
    })()"#
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn a_style_sheet_view_owns_its_document_or_shadow_root_until_release() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            globalThis.styleProbes = [];
            for (const name of ["styleSheets", "adoptedStyleSheets"]) {
                for (const shadow of [false, true]) {
                    const d = new DOMParser().parseFromString("<body><div></div>", "text/html");
                    const root = shadow ? d.body.firstChild.attachShadow({mode: "open"}) : d;
                    d.marker = 41;
                    styleProbes.push({ name, shadow, view: root[name],
                        owner: new WeakRef(root), doc: new WeakRef(d) });
                }
            }
        })()"#,
    )
    .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"styleProbes.every(({ name, shadow, view, owner, doc }) => {
                const root = owner.deref(), d = doc.deref();
                return root && d && d.marker === 41 && root[name] === view &&
                    view.length === 0 && (shadow ? root.host === d.body.firstChild : root === d);
            })"#,
        )
        .unwrap(),
        "true"
    );
    vm.eval("for (const probe of styleProbes) probe.view = null")
        .unwrap();
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval("styleProbes.every(p => p.shadow || !p.doc.deref())")
            .unwrap(),
        "true"
    );
}
