use super::*;

#[test]
fn live_tag_name_queries_preserve_nul_in_the_namespace() {
    let mut vm = detached_vm();
    assert_eq!(
        vm.eval(
            r#"(() => {
            for (const doc of [document, document.implementation.createHTMLDocument(""),
                               document.implementation.createDocument(null, "root")]) {
                const ns = "urn:茶\0v";
                const child = doc.createElementNS(ns, "foo");
                doc.documentElement.appendChild(child);
                const hits = doc.getElementsByTagNameNS(ns, "foo");
                const other = doc.getElementsByTagNameNS("urn:茶", "v\0foo");
                if (hits.length !== 1 || hits[0] !== child || other.length !== 0 ||
                    doc.getElementsByTagNameNS("*", "foo").length !== 1) return false;
                child.remove();
                if (hits.length !== 0) return false;
            }
            return true;
        })()"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn oilpan_compound_selectors_do_not_publish_ids_for_traversal_or_matching() {
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.scopeBox = document.createElement("div");
        scopeBox.innerHTML = "<article>" + "<span>x</span><b></b>".repeat(33) + "</article>";
        void 0"#,
    )
    .unwrap();
    let counts = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test();
    let initial = counts(&vm);
    assert!(initial.1 >= 99);
    assert_eq!(
        vm.eval(
            r#"(() => {
                if (scopeBox.querySelectorAll(".missing, #missing, [title]").length) return "miss";
                const select = ":scope > article > span:nth-child(2n+1)";
                globalThis.spans = scopeBox.querySelectorAll(select);
                const filled = scopeBox.querySelectorAll("span:not(:empty)");
                const blanks = scopeBox.querySelectorAll("span + b:empty");
                if (spans.length !== 33 || blanks.length !== 33 || filled.length !== 33)
                    return "counts";
                if (!Array.from(spans).every((node, i) => filled.item(i) === node))
                    return "identity";
                spans[16].note = 42;
                return "ok";
            })()"#
        )
        .unwrap(),
        "ok"
    );
    assert_eq!(counts(&vm), initial);
    collect_at_boundary(&mut vm);
    assert_eq!(counts(&vm), initial);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const mid = spans[16];
                mid.setAttribute("class", "row");
                const selected = scopeBox.querySelectorAll(":scope > article > span.row");
                if (selected.length !== 1 || selected[0] !== mid || mid.note !== 42)
                    return "published";
                const after = scopeBox.querySelectorAll({toString() {
                    mid.remove();
                    return "span:not(:empty)";
                }});
                return after.length === 32 && after[16] === spans[17] &&
                    spans.length === 33 && spans.item(16) === mid ? "ok" : "snapshot";
            })()"#
        )
        .unwrap(),
        "ok"
    );
    assert!(counts(&vm).2 > initial.2);
}

#[test]
fn oilpan_query_selector_keeps_the_first_match_unissued_until_native_use() {
    let mut vm = detached_vm();
    vm.eval(
        r#"globalThis.box = document.createElement("div");
        box.innerHTML = "<output>1</output><article><span>ab</span><span>cd</span></article>";
        void 0"#,
    )
    .unwrap();
    let counts = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test();
    let initial = counts(&vm);
    assert!(initial.1 >= 4);
    assert_eq!(
        vm.eval(
            r#"(() => {
                globalThis.head = box.querySelector("output");
                globalThis.span = box.querySelector("span");
                if (box.querySelector("i") !== null) return "miss";
                if (head.textContent !== "1" || span.textContent !== "ab") return "text";
                if (head !== box.querySelector("*") || span !== box.querySelectorAll("span")[0])
                    return "identity";
                head.note = 29;
                span.note = 42;
                return "ok";
            })()"#
        )
        .unwrap(),
        "ok"
    );
    assert_eq!(counts(&vm), initial);
    collect_at_boundary(&mut vm);
    assert_eq!(
        vm.eval(
            r#"box.querySelector("output").note === 29 &&
            box.querySelector("span").note === 42 && span === box.querySelector("span")"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(counts(&vm), initial);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const next = box.querySelector({toString() {
                    span.remove();
                    return "span";
                }});
                if (next === span || next.textContent !== "cd" || span.parentNode !== null)
                    return "conversion";
                const other = document.implementation.createHTMLDocument("");
                const retained = box.querySelector({toString() {
                    other.body.appendChild(box);
                    return "output";
                }});
                if (retained !== head || retained.note !== 29 ||
                    retained.ownerDocument !== other) return "adoption";
                try { box.querySelector("["); }
                catch (e) { return e.name === "SyntaxError" ? "ok" : e.name; }
                return "syntax";
            })()"#
        )
        .unwrap(),
        "ok"
    );
}

#[test]
fn foreign_pairing_resolves_facades_without_numbering_unrelated_query_results() {
    let mut vm = detached_vm();
    vm.eval(
        r#"(() => {
            const inert = document.implementation.createHTMLDocument("inert");
            const parsed = new DOMParser().parseFromString("<b></b>", "text/html");
            const box = globalThis.box = document.createElement("div");
            box.appendChild(document.createElement("u"));
            globalThis.alias = inert.createElement("i");
            globalThis.other = parsed.querySelector("b");
            box.appendChild(document.adoptNode(alias));
            box.appendChild(document.adoptNode(other));
            const group = globalThis.group = document.createElement("div");
            group.innerHTML = "<article><span>x</span></article>".repeat(40);
        })()"#,
    )
    .unwrap();
    let counts = |vm: &ScriptVm| vm._context_host.borrow().oilpan_number_counts_for_test();
    let before = counts(&vm);
    assert!(before.1 >= 120);
    assert_eq!(
        vm.eval(
            r#"(() => {
                const mixed = box.querySelectorAll("u, i, b");
                if (mixed.length !== 3 || box.querySelector("i") !== alias ||
                    mixed[1] !== alias || mixed.item(2) !== other ||
                    box.children[1] !== alias || box.lastChild !== other) return "aliases";
                const all = Array.from(mixed);
                if (all[0] !== box.firstChild || all[1] !== alias || all[2] !== other)
                    return "array";
                const first = group.firstChild;
                const nodes = group.querySelectorAll("article");
                if (group.querySelector("article") !== first || first !== group.children[0] ||
                    first !== nodes[0] || first.firstChild.textContent !== "x") return "first";
                return nodes.length === 40 && Array.from(nodes).every((n, i) =>
                    n === nodes[i] && n.firstChild.textContent === "x") ? "ok" : "ordinary";
            })()"#
        )
        .unwrap(),
        "ok"
    );
    assert_eq!(counts(&vm), before);
}
