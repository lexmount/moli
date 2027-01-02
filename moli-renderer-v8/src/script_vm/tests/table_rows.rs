//! Rows and row groups as containing blocks, and their relative offsets.

use super::*;

/// Three rows of 100 by 30 pixels, with two cells each.
fn rows_page(styles: &str) -> StandaloneScriptVmHarness {
    let rows = ["one", "two", "three"]
        .map(|name| {
            format!(
                "<tr id={name}Row><td id={name}Cell><a id={name} href='#'>x</a></td>
                    <td id={name}Next></td></tr>"
            )
        })
        .concat();
    let mut vm = new_parsed_test_vm(
        "https://table-rows.test/",
        &format!(
            "<!doctype html><style>
                body {{ margin: 0; font: 10px/10px sans-serif }}
                table {{ border-spacing: 0 }}
                td {{ box-sizing: border-box; width: 50px; height: 30px; padding: 0 }}
                #box {{ position: absolute; inset: 0 }}
                {styles}
            </style><table><tbody id=group>{rows}</tbody></table>"
        ),
    );
    vm.set_layout_policy(moli_page_types::LayoutPolicy::Realtime);
    vm.eval(
        "var rect = element => (r => [r.x, r.y, r.width, r.height].join(' '))(
            element.getBoundingClientRect());
         var addBox = () => { twoNext.innerHTML = '<div id=box></div>' };",
    )
    .unwrap();

    vm
}

#[test]
fn a_stretched_link_covers_its_own_row() {
    for styles in [
        "tr { position: relative } a::after { content: ''; position: absolute; inset: 0 }",
        "tr { position: relative } a { position: absolute; inset: 0 }",
        "tr { transform: translate(0) } a { position: absolute; inset: 0 }",
    ] {
        let mut vm = rows_page(styles);
        let targets = "[15, 45, 75].map(y => document.elementFromPoint(75, y)?.id).join()";
        assert_eq!(vm.eval(targets).unwrap(), "one,two,three", "{styles}");

        vm.eval(
            "twoRow.insertAdjacentHTML('beforebegin',
                `<tr><td><a id=added href='#'>x</a></td><td></td></tr>`)",
        )
        .unwrap();
        assert_eq!(vm.eval(targets).unwrap(), "one,added,two", "{styles}");
    }
}

#[test]
fn a_row_moves_its_cells_and_the_boxes_that_it_contains() {
    for (styles, expected) in [
        (
            "#twoRow { position: relative; left: 20px; top: 10px }",
            "20 40 50 30,20 40 100 30,0 60 50 30",
        ),
        (
            "#group { position: relative; top: 5px } #twoRow { position: relative; bottom: 10px }",
            "0 25 50 30,0 25 100 30,0 65 50 30",
        ),
        (
            "#group { position: relative; left: 10% }",
            "10 30 50 30,10 0 100 90,10 60 50 30",
        ),
        (
            "table { direction: rtl } tr { position: relative; left: 5px; right: 20px }",
            "30 30 50 30,-20 30 100 30,30 60 50 30",
        ),
        (
            "#twoRow { transform: translate(4px, 6px) }",
            "4 36 50 30,4 36 100 30,0 60 50 30",
        ),
    ] {
        let mut vm = rows_page(styles);
        vm.eval("addBox()").unwrap();
        assert_eq!(
            vm.eval("[twoCell, box, threeCell].map(rect).join()")
                .unwrap(),
            expected,
            "{styles}"
        );
    }
}

#[test]
fn a_contained_box_follows_when_only_the_row_changes() {
    let mut vm = rows_page("#twoRow { position: relative }");
    vm.eval("addBox()").unwrap();
    assert_eq!(vm.eval("rect(box)").unwrap(), "0 30 100 30");

    for (change, expected) in [
        ("twoRow.style.top = '7px'", "0 37 100 30"),
        ("twoRow.style.transform = 'translateX(5px)'", "5 37 100 30"),
        ("twoRow.style.transform = 'translateX(9px)'", "9 37 100 30"),
        ("oneRow.style.height = '40px'", "9 47 100 30"),
        ("twoRow.style.position = 'static'", "9 40 100 30"),
        (
            "group.style.position = 'relative'; twoRow.style.transform = ''",
            "0 0 100 100",
        ),
    ] {
        vm.eval(change).unwrap();
        assert_eq!(vm.eval("rect(box)").unwrap(), expected, "{change}");
    }
}
