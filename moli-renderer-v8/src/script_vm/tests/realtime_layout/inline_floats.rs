use super::*;

/// Every letter and space is 12 pixels wide and 20 pixels high.
const STYLE: &str = "body { margin:0; font:20px/20px MoliAhem }
    b, i { font-weight:400; font-style:normal }
    #block { width:120px }";

fn page(markup: &str) -> StandaloneScriptVmHarness {
    let vm = realtime_vm(&format!("<!doctype html><style>{STYLE}</style>{markup}"));
    vm._context_host.borrow().register_layout_test_font(
        "MoliAhem",
        include_bytes!("../../../../../moli-layout/tests/fixtures/moli-ahem.ttf").to_vec(),
    );
    vm
}

/// The places of the float and of the text after it.
const FLOAT_AND_TEXT: &str = "
    ['float', 'text'].map(id => document.getElementById(id).getBoundingClientRect())
        .map(({ x, y }) => [x, y].join()).join(' ')";

#[test]
fn white_space_collapses_through_a_float() {
    for (name, markup, expected) in [
        (
            "on both sides",
            "aa <i id=float style='float:right;width:12px;height:20px'></i> <b id=text>bb</b>",
            "108,0 36,0",
        ),
        (
            "after the float",
            "aa<i id=float style='float:right;width:12px;height:20px'></i> <b id=text>bb</b>",
            "108,0 36,0",
        ),
        (
            "at the start of the block",
            "<i id=float style='float:left;width:24px;height:20px'></i> <b id=text>bb</b>",
            "0,0 24,0",
        ),
        (
            "after a forced break",
            "aa<br><i id=float style='float:left;width:24px;height:20px'></i> <b id=text>bb</b>",
            "0,20 24,20",
        ),
    ] {
        let mut vm = page(&format!("<div id=block>{markup}</div>"));

        assert_eq!(vm.eval(FLOAT_AND_TEXT).unwrap(), expected, "{name}");
    }
}
