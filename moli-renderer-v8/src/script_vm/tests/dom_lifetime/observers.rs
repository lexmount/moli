use super::*;

fn collect_observer_cycles(vm: &mut ScriptVm) {
    collect_at_boundary(vm);
    collect_at_boundary(vm);
}

#[test]
fn idle_observers_keep_their_closure_only_while_retained() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.changes = [];
        globalThis.probes = ["idle", "cycle", "kept", "discard"].map(which => {
            const box = document.createElement("div");
            box.innerHTML = "<p><b>value</b></p>";
            function callback(records, self) {
                changes.push([self === this, records[0].attributeName, box.textContent]);
                self.disconnect();
            }
            const observer = new MutationObserver(callback);
            if (which !== 'idle') {
                observer.observe(document.body, {attributes:true});
                if (which === 'discard') {
                    document.body.setAttribute('discard', '1');
                    observer.takeRecords();
                }
                observer.disconnect();
            }
            if (which === 'cycle') box.observer = observer;
            if (which === 'kept') globalThis.keep = observer;
            return [box, observer, callback].map(x => new WeakRef(x));
        });
        globalThis.alive = () => probes.map(group =>
          group.map(x => x.deref() ? 1 : 0).join('')).join('/');
        void 0
    "#,
    )
    .unwrap();
    collect_observer_cycles(&mut vm);
    assert_eq!(vm.eval("alive()").unwrap(), "000/000/111/000");
    vm.eval(
        r#"
        keep.observe(document.body, {attributes:true});
        keep = null;
        document.body.setAttribute('test', '2');
    "#,
    )
    .unwrap();
    assert_eq!(vm.eval("changes.join('|')").unwrap(), "true,test,value");
    collect_observer_cycles(&mut vm);
    assert_eq!(vm.eval("alive()").unwrap(), "000/000/000/000");
}

#[test]
fn mutation_observations_follow_targets_and_only_weakly_reference_them_back() {
    let cases = [
        ("dead", r#""#, "0000"),
        ("observer", r#"globalThis.keep = observer;"#, "1000"),
        ("target", r#"globalThis.keep = one;"#, "1110"),
        ("descendant", r#"globalThis.keep = leaf;"#, "1110"),
        (
            "second",
            r#"observer.observe(two,{attributes:true});globalThis.keep = two;"#,
            "1001",
        ),
        (
            "disconnect",
            r#"observer.disconnect();globalThis.keep = observer;"#,
            "1000",
        ),
        (
            "capture",
            r#"const closure=new MutationObserver(()=>{ void leaf; });closure.observe(one,{attributes:true});w[0]=new WeakRef(closure);"#,
            "0000",
        ),
    ];
    let mut vm = detached_vm();
    let setup = r#"(() => {
    globalThis.log = [];
    const one = document.createElement("div"), two = document.createElement("section");
    one.innerHTML = "<article><b>a</b><br><q>b</q></article>";
    const leaf = one.firstChild.lastChild.firstChild;
    const observer = new MutationObserver(function(records, self) {
        if (self !== this) throw Error("observer identity");
        for (const entry of records) log.push(entry.attributeName);
    });
    observer.observe(one, {attributes:true,subtree:true});
    globalThis.w = [observer, one, leaf, two].map(x => new WeakRef(x));
    //KEEP
    return true;
})()"#;
    let status = "w.map(x => x.deref() ? 1 : 0).join('')";
    for (case, store, expected) in cases {
        vm.eval(&setup.replace("//KEEP", store)).unwrap();
        collect_observer_cycles(&mut vm);
        assert_eq!(vm.eval(status).unwrap(), expected, "{case}");
        if expected == "0000" {
            continue;
        }
        let op = match case {
            "observer" | "disconnect" => {
                r#"(() => {
                const target=document.createElement('span');
                keep.observe(target,{attributes:true});
                target.setAttribute('data-check','abc');
            })()"#
            }
            "descendant" => "keep.parentNode.setAttribute('data-check','abc')",
            _ => "keep.setAttribute('data-check','abc')",
        };
        vm.eval(op).unwrap();
        assert_eq!(vm.eval("log.join(',')").unwrap(), "data-check", "{case}");
        collect_observer_cycles(&mut vm);
        assert_eq!(vm.eval(status).unwrap(), expected, "{case}");
        vm.eval("keep = null; void 0").unwrap();
        collect_observer_cycles(&mut vm);
        assert_eq!(vm.eval(status).unwrap(), "0000", "{case}");
    }
}

#[test]
fn intersection_observer_keeps_its_root_while_retained_or_observing() {
    let mut vm = detached_vm();
    vm.eval(
        r#"
        globalThis.refs = ['idle', 'unobserve', 'disconnect', 'kept', 'active'].map(mode => {
            const root = document.createElement('section');
            const child = root.appendChild(document.createElement('p'));
            root.id = mode;
            const observer = new IntersectionObserver(() => root.id, {root});
            root.observer = observer;
            if (mode === 'kept') globalThis.keep = observer;
            if (mode !== 'idle' && mode !== 'kept') observer.observe(child);
            if (mode === 'unobserve') observer.unobserve(child);
            if (mode === 'disconnect') observer.disconnect();
            observer.takeRecords();
            return [new WeakRef(root), new WeakRef(observer)];
        });
        globalThis.alive = () => refs.map(pair =>
            pair.map(x => x.deref() ? 1 : 0).join('')).join('/');
        void 0
    "#,
    )
    .unwrap();
    collect_observer_cycles(&mut vm);
    assert_eq!(vm.eval("alive()").unwrap(), "00/00/00/11/11");
    assert_eq!(
        vm.eval("keep.root === refs[3][0].deref() && keep.root.id === 'kept'")
            .unwrap(),
        "true"
    );
    vm.eval(
        r#"
        keep.observe(keep.root.firstChild);
        keep = null;
        for (const [, ref] of refs.slice(3)) {
            ref.deref().disconnect();
            ref.deref().takeRecords();
        }
        void 0
    "#,
    )
    .unwrap();
    collect_observer_cycles(&mut vm);
    assert_eq!(vm.eval("alive()").unwrap(), "00/00/00/00/00");
}
