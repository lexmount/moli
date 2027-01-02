//! Lines directly in a scroll container, without a block around them.

use super::*;

const WHITE: [u8; 4] = [255; 4];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
const SELECTION: [u8; 4] = [180, 213, 255, 255];

/// Every letter is 12 pixels wide and 20 pixels high.
const STYLE: &str = "body { margin:0; font:20px/20px MoliAhem }
    i { font-style:normal }
    .scroller { width:60px; height:40px; overflow:hidden; white-space:pre }";

const BOX: &str = "<div id=box class=scroller>abcdefgh\n<span id=line
    style='background:red; color:red'>ijkl</span>\nmn<i id=atomic
    style='display:inline-block; width:10px; height:10px'></i>\nopqr</div>";

/// The places of a text, an inline element and an inline block on three lines.
const PLACES: &str = "function places() {
        const text = document.createRange();
        text.selectNode(box.firstChild);
        return [text, line, atomic].map(part => {
            const { x, y } = part.getBoundingClientRect();
            return [x, y].join();
        }).join(' ');
    }";

fn page(markup: &str) -> StandaloneScriptVmHarness {
    let mut vm = realtime_vm(&format!(
        "<!doctype html><style>{STYLE}</style><body>{markup}"
    ));
    vm._context_host.borrow().register_layout_test_font(
        "MoliAhem",
        include_bytes!("../../../../../moli-layout/tests/fixtures/moli-ahem.ttf").to_vec(),
    );
    vm.eval(PLACES).unwrap();
    vm
}

fn pixel(vm: &mut StandaloneScriptVmHarness, x: usize, y: usize) -> [u8; 4] {
    const SIDE: u32 = 100;
    let snapshot = vm
        .screenshot_layout_snapshot(moli_layout::LayoutViewport::new(SIDE, SIDE, 1.0))
        .unwrap()
        .unwrap();
    let pixels = moli_paint::raster_snapshot(&snapshot).unwrap().rgba;
    pixels.as_chunks::<4>().0[y * SIDE as usize + x]
}

#[test]
fn lines_move_with_the_scroll_position() {
    let mut vm = page(BOX);
    assert_eq!(vm.eval("places()").unwrap(), "0,0 0,20 24,46");
    let offsets = "[line.offsetLeft, line.offsetTop].join()";
    let offsets_before = vm.eval(offsets).unwrap();

    vm.eval("box.scrollTo(12, 20)").unwrap();

    assert_eq!(vm.eval("places()").unwrap(), "-12,-20 -12,0 12,26");
    assert_eq!(vm.eval(offsets).unwrap(), offsets_before);
    for (point, expected) in [
        ("2, 10", "line"),
        ("50, 10", "box"),
        ("14, 28", "atomic"),
        // The box cuts off its last line.
        ("2, 50", ""),
    ] {
        assert_eq!(
            vm.eval(&format!("document.elementFromPoint({point}).id"))
                .unwrap(),
            expected,
            "{point}"
        );
    }
}

#[test]
fn edits_keep_the_lines_at_the_scroll_position() {
    let mut vm = page(BOX);
    vm.eval("places(); box.scrollTo(12, 20); places()").unwrap();

    for (edit, expected) in [
        ("line.textContent = 'xy'", "-12,-20 -12,0 12,26"),
        (
            "box.firstChild.data = 'a longer line\\n'",
            "-12,-20 -12,0 12,26",
        ),
        ("box.style.overflow = 'auto'", "-12,-20 -12,0 12,26"),
        ("box.style.overflow = 'visible'", "0,0 0,20 24,46"),
    ] {
        assert_eq!(
            vm.eval(&format!("{edit}; places()")).unwrap(),
            expected,
            "{edit}"
        );
    }

    // The third line is below the box, which no longer clips it.
    assert_eq!(
        vm.eval("document.elementFromPoint(2, 50).id").unwrap(),
        "box"
    );
}

#[test]
fn a_mouse_offset_in_a_line_counts_from_the_scrolled_contents() {
    let mut vm = page(BOX);
    vm.eval("places(); box.scrollTo(12, 20)").unwrap();

    assert_eq!(
        vm.eval(
            "const mouse = new MouseEvent('sample', { clientX: 10, clientY: 10, view: window });
             line.dispatchEvent(mouse);
             [mouse.offsetX, mouse.offsetY, mouse.layerX, mouse.layerY].join()"
        )
        .unwrap(),
        "22,30,10,10"
    );
}

#[test]
fn an_inline_element_scrolls_into_view_through_nested_scroll_containers() {
    let mut vm = page(
        "<div id=outer class=scroller style='width:100px; height:60px'>a\nb\nc\nd<div
            id=box class=scroller>e\nf\ng\n<span id=target>h</span>\ni</div>j\nk\nl</div>",
    );
    vm.eval("target.scrollIntoView()").unwrap();

    assert_eq!(
        vm.eval(
            "[target.getBoundingClientRect().y, box.scrollTop, outer.scrollTop,
                document.elementFromPoint(5, 10).id].join()"
        )
        .unwrap(),
        "0,60,80,target"
    );
}

#[test]
fn lines_are_painted_at_the_scroll_position() {
    let mut vm = page(BOX);
    assert_eq!(pixel(&mut vm, 6, 10), BLACK);
    assert_eq!(pixel(&mut vm, 6, 30), RED);

    vm.eval("box.scrollTop = 20").unwrap();

    assert_eq!(pixel(&mut vm, 6, 10), RED);
    assert_eq!(pixel(&mut vm, 6, 30), BLACK);
    assert_eq!(pixel(&mut vm, 6, 50), WHITE);
}

#[test]
fn a_selection_is_painted_at_the_scroll_position() {
    let mut vm = page("<div id=box class=scroller style='color:transparent'>ab\ncd\nef\ngh</div>");
    vm.eval(
        "getSelection().setBaseAndExtent(box.firstChild, 3, box.firstChild, 5);
         box.scrollTop = 20",
    )
    .unwrap();

    assert_eq!(pixel(&mut vm, 6, 10), SELECTION);
    assert_eq!(pixel(&mut vm, 6, 30), WHITE);
}
