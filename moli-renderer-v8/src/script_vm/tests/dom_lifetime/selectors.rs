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
