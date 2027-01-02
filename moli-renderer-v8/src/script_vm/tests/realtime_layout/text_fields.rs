use super::*;
use crate::native_bridge::LayoutPublicationRequest;
use moli_layout::{
    LayoutFlushReason, PaintBrush, PaintColor, PaintFragment, PaintRect, PaintShape, PaintViewport,
};

/// Every letter is 12 pixels wide. A field has 90 pixels for its text and 14
/// pixels of padding.
const STYLE: &str = "
    body { margin:0 }
    input { display:block; appearance:none; font:20px/24px MoliAhem; box-sizing:border-box;
            width:104px; height:40px; border:0; padding:2px 10px 2px 4px }";

const LONG: &str = "abcd abcd abcd";

fn page(markup: &str) -> StandaloneScriptVmHarness {
    page_with_policy(markup, LayoutPolicy::Realtime)
}

fn page_with_policy(markup: &str, policy: LayoutPolicy) -> StandaloneScriptVmHarness {
    let mut vm = new_parsed_test_vm(
        "https://text-fields.test/",
        &format!("<!doctype html><meta charset=utf-8><style>{STYLE}</style><body>{markup}"),
    );
    vm.set_layout_policy(policy);
    vm._context_host.borrow().register_layout_test_font(
        "MoliAhem",
        include_bytes!("../../../../../moli-layout/tests/fixtures/moli-ahem.ttf").to_vec(),
    );
    vm.eval(
        "function sizes(field) {
            return [field.clientWidth, field.scrollWidth, field.clientHeight, field.scrollHeight].join();
        }",
    )
    .unwrap();
    vm
}

/// Chromium 156 never breaks the text of an input. Its scroll width contains
/// the padding on both sides, and a placeholder does not count.
#[test]
fn text_inputs_keep_one_line_and_report_its_width() {
    let fitting = "104,104,40,40";
    let overflowing = "104,182,40,40";
    let cases = [
        ("value=abcd".to_owned(), fitting),
        ("value='ab&#9;def'".to_owned(), "104,146,40,40"),
        ("value='a&#9;b&#9;c'".to_owned(), "104,218,40,40"),
        (
            "value='a&#9;b&#9;c' style='tab-size:4'".to_owned(),
            "104,122,40,40",
        ),
        (
            "value='a&#9;b&#9;c' style='tab-size:50px'".to_owned(),
            "104,126,40,40",
        ),
        ("value='a&#9;b&#9;c' style='tab-size:0'".to_owned(), fitting),
        ("placeholder='ab&#9;def'".to_owned(), fitting),
        (format!("value='{LONG}'"), overflowing),
        ("value='  abc  def  '".to_owned(), "104,158,40,40"),
        ("value='abcd        '".to_owned(), "104,158,40,40"),
        ("value='a&#10;b&#13;c'".to_owned(), fitting),
        ("value='ab&#12;cd&#12;ef'".to_owned(), fitting),
        ("value='ab&#8232;cd&#8233;ef'".to_owned(), "104,110,40,40"),
        (format!("type=tel value='{LONG}'"), overflowing),
        (format!("type=url value='{LONG}'"), overflowing),
        ("type=email value='abcd@abc.dummy'".to_owned(), overflowing),
        (format!("dir=rtl value='{LONG}'"), overflowing),
        (
            format!("style='text-indent:-5px' value='{LONG}'"),
            overflowing,
        ),
        (
            "style='text-indent:-5px' value='abc'".to_owned(),
            "104,109,40,40",
        ),
        (
            format!("style='white-space:pre-wrap;overflow-wrap:anywhere' value='{LONG}'"),
            overflowing,
        ),
        (
            format!("style='line-height:60px' value='{LONG}'"),
            overflowing,
        ),
        (
            format!("style='height:16px' value='{LONG}'"),
            "104,182,16,16",
        ),
        (
            format!("style='height:16px' placeholder='{LONG}'"),
            "104,104,16,16",
        ),
        ("placeholder='ab&#13;cd&#10;ef'".to_owned(), fitting),
        (format!("placeholder='{LONG}'"), fitting),
        (format!("type=password placeholder='{LONG}'"), fitting),
    ];
    let markup = cases
        .iter()
        .map(|(attributes, _)| format!("<input {attributes}>"))
        .collect::<String>();
    let mut vm = page(&markup);
    let measured = vm
        .eval("JSON.stringify(Array.from(document.querySelectorAll('input'), sizes))")
        .unwrap();
    let measured = serde_json::from_str::<Vec<String>>(&measured).unwrap();

    assert_eq!(measured.len(), cases.len());
    for ((attributes, expected), measured) in cases.iter().zip(&measured) {
        assert_eq!(measured, expected, "{attributes}");
    }
}

#[test]
fn a_text_input_keeps_one_line_after_changes_by_script() {
    let mut vm = page("<input id=field value=abcd>");
    for (change, expected) in [
        ("field.value = 'abcd abcd abcd'", "104,182,40,40"),
        ("field.style.color = 'red'", "104,182,40,40"),
        ("field.style.whiteSpace = 'normal'", "104,182,40,40"),
        ("field.style.paddingRight = '20px'", "104,192,40,40"),
        ("field.value = ''", "104,104,40,40"),
        ("field.placeholder = 'abcd abcd abcd'", "104,104,40,40"),
    ] {
        vm.eval(change).unwrap();
        assert_eq!(vm.eval("sizes(field)").unwrap(), expected, "{change}");
    }
}

#[test]
fn text_field_hints_strip_line_breaks_without_changing_the_dom_or_textarea() {
    let mut vm = page("<input id=field><textarea id=multiline></textarea>");
    vm.eval(r#"
        field.placeholder = multiline.placeholder = 'a\rb\nc\r\nd';
        multiline.style.cssText = 'font:20px/24px MoliAhem;height:40px;width:104px;padding:0;border:0';
    "#).unwrap();
    assert_eq!(vm.eval("sizes(field)").unwrap(), "104,104,40,40");
    assert_eq!(
        vm.eval(
            r#"field.getAttribute('placeholder') === 'a\rb\nc\r\nd' &&
            field.placeholder === multiline.placeholder &&
            multiline.scrollHeight > multiline.clientHeight"#
        )
        .unwrap(),
        "true"
    );
}

#[test]
fn single_line_controls_keep_their_block_extent_when_the_value_changes() {
    let mut vm = page("");
    vm.eval(
        r#"
        function check(type) {
            const field = document.createElement("input");
            field.type = type;
            document.body.append(field);
            field.value = "123456789012345678901234567890";
            const overflows = field.scrollWidth > field.clientWidth &&
                              field.scrollHeight === field.clientHeight;
            field.placeholder = field.value;
            field.value = "";
            return [overflows, sizes(field)].join();
        }
    "#,
    )
    .unwrap();
    for kind in [
        "text", "search", "email", "tel", "url", "password", "number",
    ] {
        let result = vm.eval(&format!("check('{kind}')")).unwrap();
        assert_eq!(result, "true,104,104,40,40", "{kind}");
    }
}

#[test]
fn vertical_fields_scroll_and_clip_along_the_inline_axis() {
    let mut vm =
        page("<input id=field style='width:40px; height:104px; padding:4px 2px 10px; color:red'>");
    for mode in ["vertical-rl", "vertical-lr"] {
        vm.eval(&format!(
            "field.style.writingMode='{mode}'; field.value='abcdefghijklmnop'"
        ))
        .unwrap();
        assert_eq!(vm.eval("sizes(field)").unwrap(), "40,40,104,206", "{mode}");
        assert_red_area(&mut vm, 14..30, 4..94, mode);
        vm.eval("field.placeholder=field.value; field.value=''")
            .unwrap();
        assert_eq!(vm.eval("sizes(field)").unwrap(), "40,40,104,104", "{mode}");
    }
}

/// The fixture font fills each glyph cell. Check the whole image so a
/// missing line or ink leaking into either padding edge fails this test.
fn assert_red_area(
    vm: &mut ScriptVm,
    x: std::ops::Range<usize>,
    y: std::ops::Range<usize>,
    case: &str,
) {
    let snapshot = vm
        .paint_layout_snapshot(
            PaintViewport::new(128, 128, 1.0),
            LayoutFlushReason::Screenshot,
            LayoutPublicationRequest::Screen,
        )
        .unwrap()
        .unwrap();
    let image = moli_paint::raster_snapshot(&snapshot).unwrap();
    for (row, line) in image
        .rgba
        .chunks_exact(image.width as usize * 4)
        .enumerate()
    {
        for (col, &pixel) in line.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(
                pixel == [255, 0, 0, 255],
                x.contains(&col) && y.contains(&row),
                "{case} at ({col}, {row}): {pixel:?}"
            );
        }
    }
}

/// The only thing that these pages paint red is the caret.
fn red_caret(vm: &mut ScriptVm) -> PaintRect {
    let snapshot = vm
        .paint_layout_snapshot(
            PaintViewport::new(128, 128, 1.0),
            LayoutFlushReason::Screenshot,
            LayoutPublicationRequest::Screen,
        )
        .unwrap()
        .unwrap();
    let carets = snapshot
        .fragments
        .iter()
        .filter_map(|fragment| match fragment {
            PaintFragment::Fill {
                shape: PaintShape::Rect(rect),
                brush: PaintBrush::Solid(color),
                transform,
                ..
            } if *color == PaintColor::new(1.0, 0.0, 0.0, 1.0) => {
                Some(transform.map_rect(*rect).bounding_rect())
            }
            _ => None,
        })
        .collect::<Vec<_>>();

    assert_eq!(carets.len(), 1, "{carets:?}");
    carets[0]
}

/// Typing the first letter must not move the caret, also when the line is
/// lower than the font or has a fraction of a pixel.
#[test]
fn an_empty_field_has_the_caret_of_a_field_with_text() {
    for (tag, top) in [("input", 8.0), ("textarea", 2.0)] {
        let mut vm = page(&format!(
            "<style>
                {tag} {{ display:block; appearance:none; font:20px/24px MoliAhem;
                    box-sizing:border-box; width:104px; height:40px; border:0;
                    padding:2px 10px 2px 4px; outline:none; caret-color:red }}
            </style><{tag} id=field></{tag}>"
        ));
        vm.eval("field.focus()").unwrap();

        assert_eq!(
            red_caret(&mut vm),
            PaintRect::new(4.0, top, 1.5, 24.0),
            "{tag}"
        );

        for line_height in ["24px", "32px", "10px", "17.5px", "normal"] {
            vm.eval(&format!(
                "field.style.lineHeight = '{line_height}'; field.value = ''"
            ))
            .unwrap();
            let empty = red_caret(&mut vm);
            vm.eval("field.value = 'a'; field.setSelectionRange(0, 0)")
                .unwrap();

            assert_eq!(empty, red_caret(&mut vm), "{tag} {line_height}");
        }
    }
}

#[test]
fn placeholder_font_shares_the_editor_baseline() {
    for (size, x, y) in [(10, 4..28, 18..26), (40, 4..94, 0..26)] {
        let mut vm = page(&format!(
            "<style>input::placeholder {{ font-size:{size}px; color:red; opacity:1 }}</style>
             <input placeholder=abcd>"
        ));
        assert_red_area(&mut vm, x, y, &format!("{size}px placeholder"));
    }
}

#[test]
fn text_field_clipping_follows_the_editor_after_resizing_and_repainting() {
    for policy in [LayoutPolicy::Lazy, LayoutPolicy::Realtime] {
        let mut vm = page_with_policy(
            "<style>input { color:red } ::placeholder {color:red;opacity:1}</style><input id=field>",
            policy,
        );
        for (change, columns) in [
            ("field.value = 'abcdefghijklmnop'", 4..94),
            ("field.dir = 'rtl'", 4..94),
            (
                "field.value = '';field.placeholder = 'abcdefghijklmnop'",
                4..94,
            ),
            ("field.style.color = 'blue'", 4..94),
            ("field.style.padding = '2px 20px 2px 12px'", 12..84),
            (r#"field.dir='ltr';field.placeholder='ab\rcd\nef'"#, 12..84),
        ] {
            vm.eval(change).unwrap();
            assert_red_area(&mut vm, columns, 10..26, &format!("{policy:?} {change}"));
        }
    }
}
