use super::*;

#[test]
fn range_expand_maps_word_sentence_and_block_boundaries_back_to_live_text() {
    let mut vm = new_parsed_test_vm(
        "https://ranges.test/",
        "<!doctype html><p>🌳 A ca<b>f</b>é. Next stop!<br>Last</p><p>Done.</p>",
    );
    let result = vm
        .eval(
            r#"
(() => {
    const p = document.querySelector("p");
    const [first, bold, tail, br, last] = p.childNodes;
    const r = document.createRange();
    const selection = getSelection();
    r.setStart(bold.firstChild, 0);
    r.collapse(true);
    selection.addRange(r);
    if (r.expand("word") !== undefined || r.toString() !== "café" ||
        r.startContainer !== first || r.startOffset !== 5 ||
        r.endContainer !== tail || r.endOffset !== 1) return "word";
    if (selection.getRangeAt(0) !== r || selection.anchorNode !== first ||
        selection.anchorOffset !== 5 || selection.focusNode !== tail ||
        selection.focusOffset !== 1) return "selection";
    r.expand("sentence");
    if (r.toString() !== "🌳 A café. ") return "sentence: " + r;
    r.expand("block");
    if (r.toString() !== "🌳 A café. Next stop!") return "block: " + r;
    r.setStart(tail, 4);
    r.setEnd(last, 1);
    r.expand("word");
    if (r.toString() !== "Next stop!Last") return "multiple blocks: " + r;
    r.expand("document");
    if (r.toString() !== "🌳 A café. Next stop!LastDone.") return "document: " + r;
    last.insertData(1, "-");
    if (r.toString() !== "🌳 A café. Next stop!L-astDone.") return "live";
    return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn range_expand_stays_in_its_tree_and_ignores_non_rendered_content() {
    let mut vm = new_parsed_test_vm(
        "https://ranges.test/",
        "<!doctype html><div>before<span></span>world</div><p hidden>hidden</p>",
    );
    let result = vm
        .eval(
            r#"
(() => {
    const host = document.querySelector("span");
    const shadow = host.attachShadow({mode:"open"});
    shadow.innerHTML = "<span>inside</span><span></span><p>next</p>";
    shadow.children[1].attachShadow({mode:"closed"}).textContent = "nested";
    const r = new Range();
    function at(node, offset) {
        r.setStart(node, offset);
        r.collapse(true);
    }
    for (const unit of ["word", "sentence", "block", "document"]) {
        at(shadow.firstChild.firstChild, 2);
        r.expand(unit);
        if (r.startContainer.getRootNode() !== shadow || r.endContainer.getRootNode() !== shadow ||
            r.toString() !== (unit === "document" ? "insidenext" : "inside"))
            return "inside " + unit + " " + r;
    }
    for (const unit of ["word", "sentence"]) {
        at(host.nextSibling, 0);
        r.expand(unit);
        if (r.toString() !== "world") return "after host " + unit + " " + r;
    }
    at(host.parentNode, 0);
    r.expand("word");
    if (r.toString() !== "before") return "element boundary";
    for (const node of [document.querySelector("p"), document.createTextNode("offline")]) {
        at(node, 0);
        r.expand("word");
        if (r.startContainer !== node || r.startOffset || !r.collapsed) return "hidden";
    }
    return "ok";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn range_expand_converts_the_unit_before_reading_native_boundaries() {
    let mut vm = new_parsed_test_vm("https://ranges.test/", "<!doctype html><p>one two</p>");
    let result = vm
        .eval(
            r#"
(() => {
    const text = document.querySelector("p").firstChild;
    const r = new Range();
    r.setStart(text, 1);
    r.collapse(true);
    if (r.expand.length !== 0) return "arity";
    r.expand();
    r.expand("Word");
    r.expand("line");
    if (r.startOffset !== 1 || !r.collapsed) return "unsupported";
    let calls = 0;
    const unit = {toString() { calls++; r.setStart(text, 4); return "word"; }};
    try { r.expand.call({}, unit); return "receiver"; } catch(e) {
        if (!(e instanceof TypeError) || calls) return "order";
    }
    r.setEnd = () => { throw new Error("author setEnd"); };
    r.expand(unit);
    if (calls !== 1 || r.toString() !== "two") return "converted";
    try { r.expand(Symbol()); return "symbol"; } catch(e) {
        if (!(e instanceof TypeError)) return "conversion";
    }
    r.setStart(text, 3);
    r.collapse(true);
    r.expand("word");
    return r.toString() === " " ? "ok" : "space";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}

#[test]
fn range_expand_uses_the_boundary_document_and_its_rendered_lines() {
    let mut vm = new_storage_html_test_vm("https://ranges.test/");
    let result = vm
        .eval(
            r#"
(() => {
    const frame = document.body.appendChild(document.createElement("iframe"));
    const doc = frame.contentDocument;
    doc.body.innerHTML = "<p>  red   blue<br>green</p><p>last</p>";
    const p = doc.body.firstChild;
    const r = doc.createRange();
    const expand = unit => Range.prototype.expand.call(r, unit);
    r.setStart(p.firstChild, 9);
    r.collapse(true);
    expand("word");
    if (r.toString() !== "blue" || r.startOffset !== 8 || r.endOffset !== 12) return "space: " + r;
    r.setStart(p, 1);
    r.collapse(true);
    expand("block");
    if (r.toString() !== "red   blue") return "before br: " + r;
    r.setStart(p, 2);
    r.collapse(true);
    expand("word");
    if (r.toString() !== "green") return "after br: " + r;
    expand("document");
    if (r.toString() !== "red   bluegreenlast" || r.startContainer.ownerDocument !== doc ||
        r.endContainer.ownerDocument !== doc) return "document: " + r;
    doc.documentElement.style.display = "none";
    r.setStart(p.firstChild, 3);
    r.collapse(true);
    expand("word");
    return r.collapsed && r.startOffset === 3 ? "ok" : "display";
})()
"#,
        )
        .unwrap();
    assert_eq!(result, "ok");
}
