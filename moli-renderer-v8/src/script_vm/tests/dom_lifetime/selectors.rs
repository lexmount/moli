use super::*;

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
