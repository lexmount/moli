use super::realtime_vm;

#[test]
fn white_space_collapses_through_a_float() {
    let mut vm = realtime_vm(
        r#"<!doctype html><style>
            body { margin:0; font:20px/20px MoliAhem }
            main { width:120px }
            i { display:inline-block; vertical-align:top; float:right; width:12px; height:20px }
            i.left { float:left; width:24px }
            b { font-weight:400 }
        </style><main id=line></main>"#,
    );
    vm._context_host.borrow().register_layout_test_font(
        "MoliAhem",
        include_bytes!("../../../../../moli-layout/tests/fixtures/moli-ahem.ttf").to_vec(),
    );

    // Each letter and space advances 12px. Measure every float and the following text.
    let positions = r#"Array.from(line.querySelectorAll('i,b'), el => {
        const {x, y} = el.getBoundingClientRect();
        return [x, y].join();
    }).join(' ')"#;
    for (prefix, expected) in [
        ("aa <i></i> ", "108,0 36,0"),
        ("aa <i></i>", "108,0 36,0"),
        ("aa<i></i> ", "108,0 36,0"),
        ("aa<i></i>", "108,0 24,0"),
        ("<i class=left></i> ", "0,0 24,0"),
        ("aa<br><i class=left></i> ", "0,20 24,20"),
        ("aa <i class=left></i> ", "0,0 60,0"),
        ("aa <i></i> \t<i>x</i> ", "108,0 96,0 36,0"),
        ("aa <span><i>x</i> </span>", "108,0 36,0"),
        (
            "<span style='white-space:pre'>aa <i></i> </span>",
            "108,0 48,0",
        ),
        ("aa&nbsp;<i></i> ", "108,0 48,0"),
        ("aa <i style='float:none'></i> ", "36,0 60,0"),
        ("aaaaaa <i></i> ", "108,0 84,0"), // Fits only if the spaces collapse.
    ] {
        vm.eval(&format!("line.innerHTML = `{prefix}<b>bb</b>`"))
            .unwrap();
        assert_eq!(vm.eval(positions).unwrap(), expected, "{prefix:?}");
    }
}
