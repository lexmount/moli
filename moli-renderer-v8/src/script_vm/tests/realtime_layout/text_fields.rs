use super::*;

/// Every letter is 12 pixels wide. A field has 90 pixels for its text and 14
/// pixels of padding.
const STYLE: &str = "input { font:20px/24px MoliAhem; box-sizing:border-box; width:104px;
    height:40px; border:0; padding:2px 10px 2px 4px }";

const LONG: &str = "abcd abcd abcd";

fn page(markup: &str) -> StandaloneScriptVmHarness {
    let mut vm = realtime_vm(&format!(
        "<!doctype html><meta charset=utf-8><style>{STYLE}</style><body>{markup}"
    ));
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
        (format!("value='{LONG}'"), overflowing),
        (format!("type=tel value='{LONG}'"), overflowing),
        (format!("type=url value='{LONG}'"), overflowing),
        (format!("dir=rtl value='{LONG}'"), overflowing),
        (
            format!("style='white-space:pre-wrap;overflow-wrap:anywhere' value='{LONG}'"),
            overflowing,
        ),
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
